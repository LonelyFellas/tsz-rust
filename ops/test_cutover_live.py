#!/usr/bin/env python3
"""Isolated cutover probe. Needs two locally executable API builds, nginx, PostgreSQL and Redis."""

import argparse
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
import contextlib
import getpass
import hashlib
import http.client
import json
import os
from pathlib import Path
import secrets
import shlex
import signal
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
import time
import uuid
from unittest.mock import patch

from cutover_rehearsal_stage import RehearsalStage
import deployment_business_smoke as fixtures
import deployment_host as host
import deployment_slots as slots


def port():
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        return listener.getsockname()[1]


def run(args, **kwargs):
    return subprocess.check_output(args, stderr=subprocess.PIPE, **kwargs)


def live(args, root, stack):
    for artifact in (args.bridge, args.candidate):
        assert run([artifact, "deploy-worker-handoff-version"]).strip() == b"1"
    pg_port, redis_port, web_port, tls_port, internal_port = [port() for _ in range(5)]
    assert len({pg_port, redis_port, web_port, tls_port, internal_port}) == 5
    pg = ["psql", "-XqAt", "-h", "127.0.0.1", "-p", str(pg_port), "-U", "postgres",
          "-d", "postgres", "-v", "ON_ERROR_STOP=1"]

    def sql(query):
        return run(pg, input=query.encode()).decode().strip()

    run(["initdb", "-D", root / "pg", "-U", "postgres", "-A", "trust", "--no-locale", "-E", "UTF8"])
    run(["pg_ctl", "-D", root / "pg", "-l", root / "pg.log", "-w", "start",
         "-o", f"-p {pg_port} -h 127.0.0.1 -k {root}"])
    stack.callback(run, ["pg_ctl", "-D", root / "pg", "-m", "fast", "-w", "stop"])
    processes = {}

    def launch(name, argv, *, env=None):
        with (root / (name + ".log")).open("ab") as log:
            process = subprocess.Popen(argv, cwd=root, env=env, stdout=log, stderr=log)
        processes[name] = process
        stack.callback(stop, process)
        return process

    def stop(process):
        if process.poll() is None:
            process.terminate()
            process.wait(timeout=15)

    launch("redis", ["redis-server", "--port", str(redis_port), "--bind", "127.0.0.1",
                     "--save", "", "--appendonly", "no", "--dir", root])
    cert, key = root / "cert.pem", root / "key.pem"
    run(["openssl", "req", "-new", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
         "-subj", "/CN=test.tianshengzhi.com", "-addext",
         "subjectAltName=DNS:test.tianshengzhi.com,DNS:admin-test.tianshengzhi.com",
         "-keyout", key, "-out", cert])
    context = ssl.create_default_context(cafile=cert)
    include, owner = root / "api.inc", root / "worker-slot"
    old, target = slots.Slot(port(), "first", args.bridge), slots.Slot(port(), "second", args.candidate)
    assert old.port != target.port
    include.write_text(slots.upstream(old))
    owner.with_suffix(".lock").touch()
    owner.write_text(f"{old.port}\n")
    conf = args.template.read_text()
    replacements = {
        "/etc/nginx/tsz-api-upstream.inc": str(include),
        "/etc/nginx/tsz-web-upstream.inc": str(root / "web.inc"),
        "127.0.0.1:18382": f"127.0.0.1:{internal_port}",
        "127.0.0.1:8383": f"127.0.0.1:{old.port}",
        "127.0.0.1:18384": f"127.0.0.1:{target.port}",
        '" 8383;': f'" {old.port};',
        '" 18384;': f'" {target.port};',
        "listen 443": f"listen 127.0.0.1:{tls_port}",
        "listen 80": f"listen 127.0.0.1:{web_port}",
        "/etc/letsencrypt/live/test.tianshengzhi.com/fullchain.pem": str(cert),
        "/etc/letsencrypt/live/test.tianshengzhi.com/privkey.pem": str(key),
        "/var/log/nginx/tsz-resource-errors.log": str(root / "resource.log"),
    }
    for original, replacement in replacements.items():
        conf = conf.replace(original, replacement)
    conf = "\n".join(line for line in conf.splitlines()
                     if "options-ssl-nginx.conf" not in line and "ssl_dhparam" not in line)
    (root / "web.inc").write_text("return 404;\n")
    conf_path = root / "nginx.conf"
    conf_path.write_text(f"worker_processes 2; pid {root}/nginx.pid; error_log stderr notice; "
                         f"events {{ worker_connections 512; }} http {{ access_log off; "
                         f"client_body_temp_path {root}/body; proxy_temp_path {root}/proxy; "
                         f"fastcgi_temp_path {root}/fastcgi; scgi_temp_path {root}/scgi; "
                         f"uwsgi_temp_path {root}/uwsgi; {conf} }}")
    nginx = [args.nginx, "-p", str(root), "-c", str(conf_path)]
    env = {
        "PATH": os.environ["PATH"],
        "DATABASE_URL": f"postgres://postgres@127.0.0.1:{pg_port}/postgres",
        "REDIS_URL": f"redis://127.0.0.1:{redis_port}/0",
        "JWT_SECRET": secrets.token_hex(32), "ADMIN_JWT_SECRET": secrets.token_hex(32),
        "COOKIE_SECURE": "true", "BIND_IP": "127.0.0.1", "RUST_LOG": "info",
        "TSZ_WORKER_SLOT_FILE": str(owner),
    }

    def start(slot):
        return launch(slot.unit, [slot.binary], env={**env, "PORT": str(slot.port)})

    RehearsalStage.FIRST_API_READY.announce()
    start(old)
    slots.wait_until(lambda: slots.ready(old), "first_api_ready")
    # A standby may wait for ownership, but losing its supervisor must take
    # it out of service while the old instance still owns traffic and jobs.
    RehearsalStage.STANDBY.announce()
    invalid_owner = root / "unreadable-owner"
    invalid_owner.mkdir()
    invalid_owner.with_suffix(".lock").touch()
    broken = launch("broken-standby", [target.binary], env={
        **env, "PORT": str(target.port), "TSZ_WORKER_SLOT_FILE": str(invalid_owner),
    })
    slots.wait_until(lambda: broken.poll() is not None or slots.ready(target), "broken_standby_start_timeout")
    assert broken.wait(timeout=3) != 0, "standby with a failed supervisor must exit unsuccessfully"
    assert "deployment_worker_supervisor_failed" in (root / "broken-standby.log").read_text()
    assert not slots.ready(target) and slots.ready(old)
    try:
        RehearsalStage.PROXY.announce()
        run([*nginx, "-t"])
    except subprocess.CalledProcessError as error:
        raise RuntimeError(error.stderr.decode()) from error
    proxy = launch("nginx", [*nginx, "-g", "daemon off;"])
    slots.wait_until(lambda: (root / "nginx.pid").exists() or proxy.poll() is not None, "nginx_start_timeout")
    assert proxy.poll() is None, (root / "nginx.log").read_text()

    def request(hostname, method, path, body=None, *, token=None, cookie=None):
        with contextlib.closing(http.client.HTTPSConnection(hostname, tls_port, timeout=8, context=context)) as client:
            client._create_connection = lambda address, timeout, source: socket.create_connection(("127.0.0.1", tls_port), timeout)
            values = {"Content-Type": "application/json", "Host": hostname}
            if token:
                values["Authorization"] = f"Bearer {token}"
            if cookie:
                values["Cookie"] = cookie
            client.request(method, "/api/v1/" + path, json.dumps(body) if body is not None else None, values)
            reply = client.getresponse()
            return reply.status, reply.getheader("X-TSZ-API-Slot"), reply.getheader("Set-Cookie"), json.loads(payload) if (payload := reply.read()) else None

    ssh = None
    if args.sshd:
        ssh_port = port()
        for label in ("ssh-host", "ssh-client"):
            run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", root / label])
        user = getpass.getuser()
        config = root / "sshd.conf"
        config.write_text(f"""Port {ssh_port}
ListenAddress 127.0.0.1
HostKey {root}/ssh-host
PidFile {root}/sshd.pid
AuthorizedKeysFile {root}/ssh-client.pub
PasswordAuthentication no
KbdInteractiveAuthentication no
UsePAM no
AllowUsers {user}
""")
        known_hosts = root / "known_hosts"
        known_hosts.write_text(f"[127.0.0.1]:{ssh_port} " + (root / "ssh-host.pub").read_text())
        daemon = launch("sshd", [args.sshd, "-f", config, "-D", "-e"])
        slots.wait_until(lambda: (root / "sshd.pid").is_file() or daemon.poll() is not None, "isolated_ssh_not_ready")
        assert daemon.poll() is None, (root / "sshd.log").read_text()
        ssh = ["ssh", "-F", "/dev/null", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes",
               "-o", f"UserKnownHostsFile={known_hosts}", "-o", "IdentitiesOnly=yes", "-i", str(root / "ssh-client"),
               "-p", str(ssh_port), "-T", f"{user}@127.0.0.1"]
        run([*ssh, "true"])

    RehearsalStage.AUTH.announce()
    web, admin = slots.HOSTS
    actor = uuid.uuid4()
    phone = "13900012123"
    sql(f"INSERT INTO admins (id, phone, display_name, password_hash, role, must_change_password) "
        f"VALUES ('{actor}', '{phone}', 'Isolated cutover', '{fixtures.PASSWORD_HASH}', 'super_admin', false)")
    assert request(admin, "POST", "admin/auth/login-code", {"phone": phone})[0] == 202
    status, served, cookie, logged_in = request(admin, "POST", "admin/auth/login",
                                                {"phone": phone, "password": fixtures.PASSWORD, "code": "000000"})
    assert status == 200 and served == str(old.port) and "Secure" in cookie
    cookies = [cookie.split(";", 1)[0]]
    token = logged_in["access_token"]

    evidence, errors = Counter(), []
    halt = threading.Event()

    def traffic():
        while not halt.is_set():
            for name, method, path, params in [
                (web, "GET", "i18n/capabilities?surface=web", {}),
                (admin, "GET", "admin/profile", {"token": token}),
                (admin, "POST", "admin/auth/refresh", {"body": {}, "cookie": cookies[-1]}),
            ]:
                try:
                    result, slot, rotated, _ = request(name, method, path, **params)
                    assert result == 200 and slot in {str(old.port), str(target.port)}, (name, path, result)
                    if rotated:
                        cookies.append(rotated.split(";", 1)[0])
                    if path.endswith("refresh"):
                        assert rotated and cookies[-1] != cookies[-2]
                    evidence[(path, slot)] += 1
                except Exception as error:
                    errors.append(f"{path}: {type(error).__name__} {error}")
            halt.wait(0.035)

    monitor = threading.Thread(target=traffic, daemon=True)
    monitor.start()
    stack.callback(monitor.join, 10)
    stack.callback(halt.set)
    deployment_id = str(uuid.uuid4())
    plan = {
        "deployment_id": deployment_id, "source": {"git_sha": "b" * 40}, "overlap_from": "a" * 40,
        "artifact_sha256": host.sha(target.binary),
        "baseline": {"deployment_manifest": {"artifact": {"path": str(old.binary)}}},
    }
    with patch.object(host, "TRANSACTIONS", root / "tx"), patch.object(slots, "INCLUDE", include), \
            patch.object(slots, "OWNER", owner), patch.object(slots, "LEGACY", old), \
            patch.object(slots, "SECONDARY", target), patch.object(slots, "SLOTS", {old.port: old, target.port: target}):
        host.atomic(host.state_path(plan), {
            "owner": deployment_id, "sha": plan["source"]["git_sha"],
            "plan_sha256": hashlib.sha256(json.dumps(plan, sort_keys=True, separators=(",", ":")).encode()).hexdigest(),
            "cutover": {"timings": []},
        })
        failure = [None]

        def adapter(argv):
            if argv[:2] == ["nginx", "-t"]:
                if failure[0] == "config":
                    failure[0] = None
                    include.write_text("invalid_unit_test_directive;\n")
                try:
                    return run([*nginx, "-t"])
                except subprocess.CalledProcessError as error:
                    raise host.HostError("host_command_failed") from error
            if argv[:3] == ["systemctl", "reload", "nginx"]:
                if failure[0] == "reload":
                    failure[0] = None
                    raise host.HostError("host_command_failed")
                if failure[0] == "ssh_disconnect":
                    failure[0] = None
                    sent = root / "reload-signal-sent"
                    if ssh:
                        command = shlex.join([sys.executable, "-c",
                            "import os,pathlib,signal,sys,time; os.kill(int(sys.argv[1]),signal.SIGHUP); "
                            "pathlib.Path(sys.argv[2]).touch(); time.sleep(2)",
                            str(proxy.pid), str(sent)])
                        peer = launch("ssh-client", [*ssh, command])
                        slots.wait_until(lambda: sent.is_file() or peer.poll() is not None, "ssh_reload_signal_missing", seconds=2)
                        assert sent.is_file() and peer.poll() is None
                        peer.kill()
                        assert peer.wait(timeout=3) != 0
                    else:
                        proxy.send_signal(signal.SIGHUP)
                    raise SystemExit("reload connection dropped before acknowledgement")
                proxy.send_signal(signal.SIGHUP)
                return b""
            if argv[0] == "curl":
                adapted = [str(item).replace(":443:127.0.0.1", f":{tls_port}:127.0.0.1")
                           .replace(":18382/", f":{internal_port}/") for item in argv]
                url = adapted[adapted.index("\n%{http_code}") + 1]
                if url.startswith("https://"):
                    adapted[adapted.index(url)] = url.replace("/api/v1/", f":{tls_port}/api/v1/")
                    adapted.extend(["--cacert", str(cert)])
                try:
                    return run(adapted)
                except subprocess.CalledProcessError as error:
                    raise host.HostError("host_command_failed") from error
            raise AssertionError(argv)

        def worker_ids(_run, *, shutting_only=False):
            # This isolated nginx has only workers as children (no cache manager).
            # Under amd64 emulation ps may retain the original command line after fork.
            rows = run(["ps", "-axo", "pid=,ppid=,command="]).decode().splitlines()
            return {row.split()[0]: row.split()[2:] for row in rows
                    if row.split()[1] == str(proxy.pid)
                    and (not shutting_only or "nginx: worker process is shutting down" in row)}

        def drained(workers):
            return not set(workers) & set(worker_ids(None))

        def connections_drained(_run, service):
            probe = subprocess.run(["lsof", "-t", f"-iTCP:{service.port}", "-sTCP:ESTABLISHED"],
                                   capture_output=True, check=False)
            return probe.returncode == 1 and not probe.stdout

        with patch.object(host, "run", side_effect=adapter), patch.object(slots, "nginx_workers", worker_ids), \
                patch.object(slots, "workers_drained", drained), patch.object(slots, "connections_drained", connections_drained):
            RehearsalStage.ROUTE_SWITCH.announce()
            slots.verify_route(adapter, old)
            with patch.object(host, "formal_identity"):
                try:
                    host.overlap_action("route_switch", plan, None)
                except host.HostError as error:
                    assert str(error) == "candidate_not_ready_for_route_switch"
                else:
                    raise AssertionError("Unready candidate passed the route gate")
            slots.verify_route(adapter, old)
            start(target)
            slots.wait_until(lambda: slots.ready(target), "second_api_ready")
            for rejected in ("config", "reload"):
                failure[0] = rejected
                try:
                    host.switch_overlap_route(plan, target, key=rejected)
                except host.HostError as error:
                    assert str(error) == {"config": "api_nginx_config_test_failed", "reload": "api_nginx_reload_failed"}[rejected]
                    host.switch_overlap_route(plan, old, key=f"undo-{rejected}")
                    host.drain_overlap(plan, target, old, key=f"undo-{rejected}")
                else:
                    raise AssertionError(f"Expected {rejected} failure")

            # PostgreSQL holds the production list-writer lock while the old API
            # is already processing one real, uniquely identified write.
            RehearsalStage.IN_FLIGHT_WRITE.announce()
            blocker = subprocess.Popen(pg, text=True, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            try:
                blocker.stdin.write("BEGIN; SELECT pg_advisory_xact_lock(hashtextextended('lexicon_next.list-writer',0)); SELECT 'locked';\n")
                blocker.stdin.flush()
                assert blocker.stdout.readline().strip() == ""
                assert blocker.stdout.readline().strip() == "locked"
                with ThreadPoolExecutor() as pool:
                    pending = pool.submit(request, admin, "POST", "admin/lexicon-next/entries",
                                          {"target_language": "en", "kind": "word", "headword": "cutoverfixture"}, token=token)
                    slots.wait_until(lambda: sql("SELECT count(*) FROM pg_locks WHERE locktype='advisory' AND NOT granted") == "1",
                                     "lexicon_write_not_in_flight", seconds=2)
                    failure[0] = "ssh_disconnect"
                    try:
                        host.switch_overlap_route(plan, target, key="forward_route")
                    except SystemExit as error:
                        assert str(error) == "reload connection dropped before acknowledgement"
                    else:
                        raise AssertionError("Expected reload response loss")
                    slots.wait_until(lambda: host.check_live_route(target), "nginx_did_not_reload")
                    with patch.object(slots, "nginx_workers", side_effect=AssertionError("reloaded after acknowledgement loss")):
                        host.switch_overlap_route(plan, target, key="forward_route")
                    assert not pending.done()
                    snapshot = host.state(plan)["cutover"]["forward_route"]["workers"]
                    assert not drained(snapshot)
                    blocker.stdin.write("COMMIT;\\q\n")
                    blocker.stdin.flush()
                    status, served, _, entry = pending.result(timeout=7)
                    assert status == 201 and served == str(old.port), (status, served)
                    host.drain_overlap(plan, old, target, key="forward_route")
            finally:
                if blocker.poll() is None:
                    blocker.terminate()
                blocker.communicate(timeout=5)

            assert request(admin, "GET", f"admin/lexicon-next/entries/{entry['id']}", token=token)[1] == str(target.port)
            read_status, _, _, loaded = request(admin, "GET", f"admin/lexicon-next/entries/{entry['id']}", token=token)
            assert read_status == 200 and loaded["id"] == entry["id"]
            assert loaded["revision"] == entry["revision"] == 1
            assert loaded["draft"]["headword"] == "cutoverfixture"
            assert sql(f"SELECT count(*) FROM lexicon_next.entries WHERE owner_id='{actor}'") == "1"
            assert sql(f"SELECT count(*) FROM lexicon_next.draft_revisions WHERE entry_id='{entry['id']}'") == "1"
            status, served, _, candidate_entry = request(admin, "POST", "admin/lexicon-next/entries", {
                "target_language": "en", "kind": "word", "headword": "candidatefixture",
            }, token=token)
            assert status == 201 and served == str(target.port)
            RehearsalStage.ROLLBACK.announce()
            host.switch_overlap_route(plan, old, key="rollback_route")
            host.drain_overlap(plan, target, old, key="rollback_route")
            assert request(admin, "GET", f"admin/lexicon-next/entries/{entry['id']}", token=token)[1] == str(old.port)
            status, served, _, reread = request(admin, "GET", f"admin/lexicon-next/entries/{candidate_entry['id']}", token=token)
            assert status == 200 and served == str(old.port)
            assert reread["id"] == candidate_entry["id"] and reread["revision"] == candidate_entry["revision"]
            assert reread["draft"]["headword"] == "candidatefixture"
            assert sql(f"SELECT count(*) FROM lexicon_next.entries WHERE owner_id='{actor}'") == "2"
            assert sql(f"SELECT count(*) FROM lexicon_next.draft_revisions WHERE entry_id IN "
                       f"('{entry['id']}', '{candidate_entry['id']}')") == "2"
            host.switch_overlap_route(plan, target, key="second_forward_route")
            host.drain_overlap(plan, old, target, key="second_forward_route")

        RehearsalStage.WORKER_HANDOFF.announce()
        assert "deployment_workers_started" in (root / "first.log").read_text()
        assert "deployment_workers_started" not in (root / "second.log").read_text()
        stop(processes[old.unit])
        assert "deployment_workers_drained" in (root / "first.log").read_text()
        assert not slots.worker_lock_held()
        slots.atomic_text(owner, f"{target.port}\n")
        slots.wait_until(slots.worker_lock_held, "worker_handoff_timeout")
        slots.wait_until(lambda: "deployment_workers_started" in (root / "second.log").read_text(), "worker_start_missing")
        RehearsalStage.TRAFFIC.announce()
        slots.wait_until(lambda: all(evidence[(path, str(slot.port))] >= 3 for slot in (old, target) for path in
                         ("i18n/capabilities?surface=web", "admin/profile", "admin/auth/refresh")), "insufficient_traffic")
    halt.set()
    monitor.join()
    assert not errors, errors
    print(json.dumps({"https_requests": sum(evidence.values()), "per_path_by_slot": {
        path: [evidence[(path, str(slot.port))] for slot in (old, target)]
        for path, _ in evidence}, "failures": len(errors), "admin_refresh_rotations": len(cookies) - 1,
        "in_flight_lexicon_writes": 1, "persisted_entries": 2, "persisted_revisions": 2,
        "unready_candidate_rejected": True, "rejected_config": True, "rejected_reload": True,
        "routing_reconciled": True, "actual_ssh_disconnect": bool(ssh), "rollback": True,
        "old_reads_candidate_write": True, "worker_handoff": True}, sort_keys=True))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bridge", type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument("--candidate", type=lambda value: Path(value).resolve(), required=True)
    parser.add_argument("--nginx", required=True)
    parser.add_argument("--sshd", help="OpenSSH server executable for a real loopback disconnect test")
    parser.add_argument("--template", type=Path, required=True)
    args = parser.parse_args()
    RehearsalStage.SETUP.announce()
    assert hashlib.sha256(args.bridge.read_bytes()).digest() != hashlib.sha256(args.candidate.read_bytes()).digest()
    with tempfile.TemporaryDirectory(prefix="tsz-api-cutover-") as directory, contextlib.ExitStack() as cleanup:
        live(args, Path(directory), cleanup)
        RehearsalStage.CLEANUP.announce()

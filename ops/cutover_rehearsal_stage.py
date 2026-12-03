"""Fixed diagnostic markers shared by the isolated probe and its CI caller."""

from enum import Enum
import sys


class RehearsalStage(Enum):
    SETUP = "setup"
    FIRST_API_READY = "first_api_ready"
    STANDBY = "standby"
    PROXY = "proxy"
    AUTH = "auth"
    ROUTE_SWITCH = "route_switch"
    IN_FLIGHT_WRITE = "in_flight_write"
    ROLLBACK = "rollback"
    WORKER_HANDOFF = "worker_handoff"
    TRAFFIC = "traffic"
    CLEANUP = "cleanup"

    def announce(self):
        print(f"cutover-stage={self.value}", file=sys.stderr, flush=True)


def failure_reason(stderr, *, timed_out=False):
    # TimeoutExpired carries bytes even when subprocess.run requested text.
    if isinstance(stderr, bytes):
        stderr = stderr.decode(errors="replace")
    reason = "overlap_rehearsal_timeout" if timed_out else "overlap_rehearsal_failed"
    for line in reversed((stderr or "").splitlines()):
        if line.startswith("cutover-stage="):
            value = line.removeprefix("cutover-stage=")
            if value in {stage.value for stage in RehearsalStage}:
                return f"{reason}:{value}"
            break
    return reason

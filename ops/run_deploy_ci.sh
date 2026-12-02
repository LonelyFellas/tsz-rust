#!/usr/bin/env bash
set -euo pipefail

root="$1"
shift
mkdir -p "$root"

retry_action() {
  if [[ -f "$1/result.json" ]]; then
    python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("retry_action") or "")' "$1/result.json"
  fi
}

for retry in 1 2; do
  directory="$root/attempt-$retry"
  mkdir "$directory"
  set +e
  python3 -u ops/deploy_ci.py deploy \
    --sha "$DEPLOY_SHA" --run-id "$DEPLOY_CI_RUN" --attempt "$DEPLOY_CI_ATTEMPT" \
    --directory "$directory" "$@" \
    2>&1 | tee "$root/controller-$retry.log"
  status=${PIPESTATUS[0]}
  set -e
  if [[ "$status" -eq 0 ]]; then
    exit 0
  fi
  action="$(retry_action "$directory")"
  if [[ "$action" == "resume" ]]; then
    for delay in 5 15 30; do
      sleep "$delay"
      if python3 -u ops/deploy_ci.py resume \
          --sha "$DEPLOY_SHA" --run-id "$DEPLOY_CI_RUN" --attempt "$DEPLOY_CI_ATTEMPT" \
          --directory "$directory" "$@" 2>&1 | tee -a "$root/controller-$retry.log"; then
        exit 0
      fi
      action="$(retry_action "$directory")"
      if [[ "$action" != "resume" ]]; then
        break
      fi
    done
  fi
  if [[ "$retry" -eq 2 ]]; then
    exit "$status"
  fi
  case "$action" in
    ssh_upload)
      [[ "${1:-}" == "--pull-from-github" ]] || exit "$status"
      shift
      set -- --public-ssh-fallback "$@"
      echo "GitHub artifact pull failed before cutover; retrying by direct SSH upload" | tee -a "$root/controller-$retry.log" >&2
      ;;
    retry_upload)
      echo "Direct SSH upload failed before cutover; retrying" >&2
      ;;
    *) exit "$status" ;;
  esac
  sleep 30
done
exit 1

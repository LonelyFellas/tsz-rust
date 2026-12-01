#!/usr/bin/env bash
set -euo pipefail

root="$1"
shift
mkdir -p "$root"

# "blocked" on an upload failure is emitted after recovery verified no cutover
# and released the transaction. Keep an uncertain owner on its recovery path.
pull_aborted_before_cutover() {
  python3 -c '
import json, sys
with open(sys.argv[1]) as source:
    result = json.load(source)
sys.exit(not (result.get("status") == "blocked" and result.get("failed_stage") == "artifact_pull_failed"))
' "$1"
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
  if [[ -f "$directory/plan.json" && -f "$directory/result.json" ]] &&
    python3 -c 'import json,sys; sys.exit(not (json.load(open(sys.argv[1])).get("overlap_from") and json.load(open(sys.argv[2])).get("status") == "manual_required"))' \
      "$directory/plan.json" "$directory/result.json"; then
    for delay in 5 15 30; do
      sleep "$delay"
      if python3 -u ops/deploy_ci.py resume \
          --sha "$DEPLOY_SHA" --run-id "$DEPLOY_CI_RUN" --attempt "$DEPLOY_CI_ATTEMPT" \
          --directory "$directory" "$@" 2>&1 | tee -a "$root/controller-$retry.log"; then
        exit 0
      fi
      if ! python3 -c 'import json,sys; sys.exit(json.load(open(sys.argv[1])).get("status") != "manual_required")' "$directory/result.json"; then
        break
      fi
    done
    # A busy host operation can finish aborting on resume.
    if ! pull_aborted_before_cutover "$directory/result.json"; then
      exit "$status"
    fi
  fi
  if [[ "$retry" -eq 2 ]]; then
    exit "$status"
  fi
  recovery_error=""
  failed_stage=""
  if [[ -f "$directory/result.json" ]]; then
    recovery_error="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("recovery_error", ""))' "$directory/result.json")"
    failed_stage="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("failed_stage", ""))' "$directory/result.json")"
  fi
  if [[ "$failed_stage" == "artifact_pull_failed" ]]; then
    if [[ "${1:-}" != "--pull-from-github" ]] || ! pull_aborted_before_cutover "$directory/result.json"; then
      exit "$status"
    fi
    shift
    echo "GitHub artifact pull failed before cutover; retrying by direct SSH upload" | tee -a "$root/controller-$retry.log" >&2
  elif [[ "$recovery_error" != "remote_operation_busy" && "$failed_stage" != "artifact_upload_failed" ]]; then
    exit "$status"
  fi
  echo "backend deployment retry $retry after $failed_stage/$recovery_error" >&2
  sleep 30
done
exit 1

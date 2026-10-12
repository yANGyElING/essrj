#!/usr/bin/env bash
# Agent: supply exact steps and the symptom in HITL_STEPS / HITL_SYMPTOM.
# User: execute the steps, report pass (symptom absent) or fail (present),
# then paste redacted evidence and end input with EOF (Ctrl-D).
# stdout captures the run; exit 0 = pass, 1 = fail, 2 = incomplete/invalid.
# This template does not modify files or run the supplied steps itself.
set -u

if [ -z "${HITL_STEPS:-}" ] || [ -z "${HITL_SYMPTOM:-}" ]; then
  printf '%s\n' 'Set HITL_STEPS and HITL_SYMPTOM before running this template.' >&2
  exit 2
fi

printf 'Steps:\n%s\n\nSymptom to check:\n%s\n' "$HITL_STEPS" "$HITL_SYMPTOM"
printf '%s\n' 'Execute these steps, then enter pass (absent) or fail (present):'
if ! IFS= read -r verdict; then
  printf '%s\n' 'No verdict received.' >&2
  exit 2
fi
case "$verdict" in
  pass) result_code=0 ;;
  fail) result_code=1 ;;
  *) printf '%s\n' 'Expected pass or fail.' >&2; exit 2 ;;
esac

printf '%s\n' 'Paste redacted evidence, then end input with EOF. Never paste secrets:'
has_evidence=false
while IFS= read -r evidence_line || [ -n "$evidence_line" ]; do
  case "$evidence_line" in
    *[![:space:]]*) has_evidence=true ;;
  esac
  printf '%s\n' "$evidence_line"
done
if [ "$has_evidence" != true ]; then
  printf '%s\n' 'Evidence is required; verdict remains unverified.' >&2
  exit 2
fi
printf 'HITL_RESULT=%s\n' "$verdict"
exit "$result_code"

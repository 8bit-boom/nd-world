#!/bin/sh
# Adds how long a test step took, how many tests it ran and the disk it used to the run's summary. Use: ci-report.sh <title> <start-seconds> <log>
title=$1
took=$(($(date +%s) - $2))
counts=$(grep -o 'test result: .*' "$3" | awk '{p+=$4; f+=$6; i+=$8; n++} END {printf "%d passed, %d failed, %d ignored, %d test programs", p, f, i, n}')
nextest=$(sed 's/\x1b\[[0-9;]*m//g' "$3" | grep -E '^ *Summary \[' | tail -1)
{
  echo "### $title"
  echo "- time: $((took / 60)) min $((took % 60)) s"
  echo "- tests: ${nextest:-$counts}"
  echo "- disk: $(df -h . | awk 'NR==2 {print $3 " used, " $4 " free"}'), rust/target $(du -sh target 2>/dev/null | cut -f1)"
} >> "${GITHUB_STEP_SUMMARY:-/dev/stdout}"

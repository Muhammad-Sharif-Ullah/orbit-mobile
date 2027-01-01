#!/bin/sh
# Wait until a new emulator has finished setting itself up.
#
# In its first minutes Google's services hand out new settings, and apps are killed to read them,
# also the one being tested: Settings' search page closed in the middle of a test (2027-01-01).
# Done when nothing of this was logged for 40 s; after 5 minutes the tests start anyway.
signs='killing of process to refresh|PhenotypeCommitListener|PhenotypeFlagCommitter'
quiet=40
waited=0
while [ "$waited" -lt 300 ]; do
    now=$(adb shell date +%s | tr -d '\r')
    last=$(adb logcat -d -v epoch | grep -aE "$signs" | tail -1 | awk '{ print int($1) }')
    up=$(adb shell cat /proc/uptime | cut -d. -f1)
    if [ "${up:-0}" -ge 120 ] && [ $((${now:-0} - ${last:-0})) -ge "$quiet" ]; then
        echo "The emulator is ready: nothing was set up for $quiet s (running for $up s)."
        exit 0
    fi
    sleep 5
    waited=$((waited + 5))
done
echo "::warning::The emulator was still setting itself up after 5 minutes; the tests start anyway."

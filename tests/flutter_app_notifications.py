"""Verify notifications the app posts through NSNotificationCenter.

The app notifications fixture's Objective-C probe
(tests/fixtures/flutter_app_notifications.m) posts its own notifications to
selector and block observers and logs what each observer heard and when each
post returned; it runs its checks while the app launches and again from a
method channel call. Its Swift app delegate posts and observes with
NotificationCenter.default and reports "OK" through Dart. Ycode keeps the log in
the app container's NSUserDefaults property list, which the test reads.

It checks that each post reaches the observers that match its name and object,
in registration order, before it returns; that observers without a name or
object hear every notification or sender; that nested posts and observers
removed during a post behave as in iOS; that the NSNotification carries its
name, object, and userInfo; and that the result panel turned green.
"""

import argparse
import os
from pathlib import Path
import plistlib
import shutil
import subprocess
import sys
import tempfile

from flutter_counter import DEVICE_PROFILES
from flutter_swift_lifetimes import verify_swift_lifetimes

DEFAULT_FRAMES = 1
DOMAIN = "com.example.ycodeAppNotificationsFixture"
PROBE = "YcodeProbeNotification"


def phase(name):
    return [
        f"begin {name}",
        "plain post",
        f"named:{PROBE} object=nil info=nil",
        f"block:{PROBE} object=nil info=nil",
        f"anyName:{PROBE} object=nil info=nil",
        "plain returned",
        "info post",
        f"named:{PROBE} object=one info=v1",
        f"fromOne:{PROBE} object=one info=v1",
        f"block:{PROBE} object=one info=v1",
        f"anyName:{PROBE} object=one info=v1",
        "info returned",
        "other post",
        "anyName:YcodeOtherNotification object=two info=v2",
        "anyFromTwo:YcodeOtherNotification object=two info=v2",
        "other returned",
        "removed post",
        f"named:{PROBE} object=one info=nil",
        "removed returned",
        "nested post",
        "outer:outer begin",
        "inner:YcodeInnerNotification object=nil info=nil",
        "outer:outer end",
        "nested returned",
        "remove post",
        "remover:removes victim",
        "selfRemoving:YcodeRemoveNotification object=nil info=nil",
        "selfRemoving:removed itself",
        "survivor:YcodeRemoveNotification object=nil info=nil",
        "remove returned",
        "again post",
        "remover:removes victim",
        "survivor:YcodeRemoveNotification object=nil info=nil",
        "again returned",
        "made name=YcodeMadeNotification YcodeMadeNotification object=one info=v3",
        "made post",
        "made:YcodeMadeNotification object=one info=v3 same",
        "made returned",
        "init post",
        "made:YcodeMadeNotification object=two info=nil same",
        "init returned",
        "queue post",
        "mainQueue:YcodeQueueNotification object=nil info=nil",
        "ownQueue:YcodeQueueNotification object=nil info=nil",
        "queue returned",
        "now post",
        "postNow:YcodeNowNotification object=nil info=nil",
        "now returned",
        "queued",
        f"end {name}",
    ]


EXPECTED = phase("launch") + ["swift OK"] + phase("channel")


# What NSNotificationQueue posts from the run loop after each phase: the two
# coalesced ASAP notifications once, then the idle one.
QUEUED = ["queued:YcodeAsapNotification", "queued:YcodeIdleNotification"]


def check_log(log):
    queued = [index for index, entry in enumerate(log) if entry.startswith("queued:")]
    if [log[index] for index in queued] != QUEUED * 2:
        raise ValueError(f"unexpected NSNotificationQueue posts: {[log[index] for index in queued]}")
    ends = [log.index(end) for end in ("end launch", "end channel") if end in log]
    if len(ends) != 2 or not (ends[0] < queued[0] and ends[1] < queued[2]):
        raise ValueError("NSNotificationQueue posted before the checks that queued them returned")
    log = [entry for entry in log if not entry.startswith("queued:")]
    if log == EXPECTED:
        return
    for index, (got, want) in enumerate(zip(log, EXPECTED)):
        if got != want:
            break
    else:
        index = min(len(log), len(EXPECTED))
    raise ValueError(
        f"the notification log differs from iOS's at entry {index}:\n  "
        + "\n  ".join(log[max(0, index - 3) : index + 6])
        + "\nexpected:\n  "
        + "\n  ".join(EXPECTED[max(0, index - 3) : index + 6])
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ycode", type=Path)
    parser.add_argument("bundle", type=Path)
    parser.add_argument("frames", type=Path)
    parser.add_argument("--target-frames", type=int, default=DEFAULT_FRAMES)
    parser.add_argument("--device-profile", choices=DEVICE_PROFILES, default="iphone")
    args = parser.parse_args()
    args.frames.mkdir(parents=True, exist_ok=True)
    final = args.frames.resolve() / f"app-notifications-{args.device_profile}.ppm"
    final.unlink(missing_ok=True)
    container = Path(tempfile.mkdtemp(prefix="ycode-app-notifications-"))
    try:
        env = {key: value for key, value in os.environ.items() if not key.startswith("YCODE_")}
        env.update(
            YCODE_DEVICE_PROFILE=args.device_profile,
            YCODE_TARGET_FRAMES=str(args.target_frames),
            YCODE_SCREENSHOT_PPM=str(final),
            YCODE_APP_CONTAINER=str(container),
        )
        result = subprocess.run(
            [args.ycode.resolve(), "simulate", args.bundle.resolve()],
            env=env,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=600,
        )
        sys.stderr.write(result.stderr)
        if result.returncode != 0:
            raise SystemExit(f"ycode exited with status {result.returncode}")
        preferences = container / "Library" / "Preferences" / f"{DOMAIN}.plist"
        log = plistlib.loads(preferences.read_bytes()).get("ycodeAppNotificationsLog", [])
        check_log(log)
    finally:
        shutil.rmtree(container, ignore_errors=True)
    verify_swift_lifetimes(final, args.device_profile)
    print(
        f"The probe's {len(EXPECTED)} log entries match iOS's observers and order, at launch and "
        "from a method channel call; the Swift checks passed and the panel is green."
    )


if __name__ == "__main__":
    main()

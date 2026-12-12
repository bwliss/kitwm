# Capturing animations

Kit can write every composited frame to disk for artifact review. The capture
path is env-gated and never runs in a normal session:

```sh
KIT_CAPTURE_DIR=/tmp/kit-frames \
KIT_CAPTURE_TRIGGER=/tmp/kit-capture-on \
KIT_CAPTURE_EVERY=1 \
KIT_CAPTURE_LIMIT=120 \
kitwm --drm
```

Frames are written as `frame-NNNNN.ppm` only while the trigger file exists.
Arm a recording by creating the trigger, run the animation, then remove it.

Combine the frames into a labelled contact sheet:

```sh
scripts/capture-sheet.py /tmp/kit-frames /tmp/kit-sheet.png \
  --columns 8 --crop 200,100,880,650 --thumb 240x180
```

The script reports entirely black frames and frames identical to their
predecessor, which makes a dropped animation tick or a scene that failed to
update obvious at a glance.

## Session lock fallback

`scripts/session-lock-test.c` is a minimal `ext-session-lock` client. Build it
against the staging protocol:

```sh
XML=/usr/share/wayland-protocols/staging/ext-session-lock/ext-session-lock-v1.xml
TMP=$(mktemp -d)
wayland-scanner client-header "$XML" "$TMP/ext-session-lock-v1-client-protocol.h"
wayland-scanner private-code "$XML" "$TMP/ext-session-lock-v1-protocol.c"
cc -O2 -o target/session-lock-test scripts/session-lock-test.c \
  "$TMP/ext-session-lock-v1-protocol.c" -I"$TMP" $(pkg-config --cflags --libs wayland-client)
```

Run it against a DRM or nested Kit instance, confirm the output is covered,
then kill the client. After one second Kit shows the `Whoops...` card. The
password is checked with PAM through the `login` service.

The VM path does not need root when seatd is running and the user is in the
`seat`, `video` and `render` groups:

```sh
sudo systemctl enable --now seatd
sudo -u "$USER" env XDG_RUNTIME_DIR=/tmp/kit-user \
  LIBSEAT_BACKEND=seatd KIT_ALLOW_SOFTWARE_VULKAN=1 \
  ./target/debug/kitwm --drm --xwayland-display 10
```

`KIT_DRM_DIRECT=1` keeps the legacy direct-open path for a root VM without a
session manager.

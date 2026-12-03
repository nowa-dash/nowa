#!/usr/bin/env bash
set -euo pipefail

IMG=$1
DASH=$2
[ -f "$DASH" ] || { echo "binary not found: $DASH" >&2; exit 1; }

BOOT_MB=256
ROOT=$(mktemp -d)

# Install the system into $ROOT. Package scripts run in a chroot, so it needs /dev and /proc.
mkdir -p "$ROOT/etc/apk" "$ROOT/dev" "$ROOT/proc"
cp -r /etc/apk/keys /etc/apk/repositories "$ROOT/etc/apk/"
# Before apk installs the kernel, so its trigger builds the initramfs with these features (SD card and USB)
install -Dm644 rootfs/etc/mkinitfs/mkinitfs.conf "$ROOT/etc/mkinitfs/mkinitfs.conf"
mount --bind /dev "$ROOT/dev"
mount -t proc proc "$ROOT/proc"
trap 'umount "$ROOT/dev" "$ROOT/proc" 2>/dev/null || true' EXIT

apk --root "$ROOT" --initdb --update-cache --no-cache add \
	alpine-base \
	linux-rpi \
	raspberrypi-bootloader \
	eudev \
	udev-init-scripts-openrc \
	bash \
	sudo \
	openssh \
	e2fsprogs \
	dosfstools \
	exfatprogs \
	networkmanager \
	networkmanager-wifi \
	networkmanager-openrc \
	wpa_supplicant \
	dbus \
	dbus-openrc \
	mesa-dri-gallium \
	mesa-egl \
	mesa-gles \
	mesa-gbm \
	libinput \
	libxkbcommon \
	alsa-lib \
	fontconfig \
	font-dejavu \
	font-noto-all \
	font-noto-cjk \
	pipewire \
	pipewire-pulse \
	pipewire-alsa \
	wireplumber \
	pipewire-openrc \
	pipewire-pulse-openrc \
	wireplumber-openrc \
	bluez \
	bluez-openrc \
	libgcc \
	libstdc++

run() { chroot "$ROOT" "$@"; }

# User "driver" runs the dash; it gets the devices logind would hand out elsewhere
run adduser -D -s /bin/bash driver
for group in wheel video input audio plugdev; do run addgroup driver "$group"; done
echo "driver:driver" | run chpasswd
echo "root:root" | run chpasswd

cp -r rootfs/. "$ROOT/"
install -Dm755 "$DASH" "$ROOT/usr/local/bin/nowa-dash"
# driver's user services (PipeWire etc.), started at boot by the user.driver service
mkdir -p "$ROOT/home/driver/.config/rc/runlevels/default"
for s in dbus pipewire wireplumber pipewire-pulse mpris-proxy; do
	ln -s "/etc/user/init.d/$s" "$ROOT/home/driver/.config/rc/runlevels/default/$s"
done
ln -s user "$ROOT/etc/init.d/user.driver"
# PipeWire rejects a PulseAudio login without a 256-byte cookie (contents unchecked), and nothing else creates one
mkdir -p "$ROOT/home/driver/.config/pulse"
head -c 256 /dev/zero >"$ROOT/home/driver/.config/pulse/cookie"
run chown -R driver:driver /home/driver
mkdir -p "$ROOT/storage/music"
run chown -R driver:driver /storage
chmod -R 777 "$ROOT/storage"

# Crash the workflow if there are missing runtime dependencies
if run ldd /usr/local/bin/nowa-dash 2>&1 | grep -i 'not found'; then exit 1; fi


# Services. udev instead of mdev, because libinput needs it.
for s in devfs dmesg udev udev-trigger; do run rc-update add "$s" sysinit; done
for s in modules sysctl hostname bootmisc syslog swclock seedrng loopback; do run rc-update add "$s" boot; done
for s in udev-postmount dbus networkmanager ntpd bluetooth sshd user.driver nowa; do run rc-update add "$s" default; done
for s in killprocs mount-ro savecache; do run rc-update add "$s" shutdown; done
sed -i 's/^#\?rc_parallel=.*/rc_parallel="YES"/' "$ROOT/etc/rc.conf"
# The Pi has no clock battery: start from the build time (swclock) until ntpd gets the real time
mkdir -p "$ROOT/var/lib/misc"
touch "$ROOT/var/lib/misc/openrc-shutdowntime"

umount "$ROOT/dev" "$ROOT/proc"

# Filesystem ids, so fstab and cmdline.txt don't depend on the device name (SD card or USB)
ROOT_UUID=$(cat /proc/sys/kernel/random/uuid)
BOOT_ID=$(head -c4 /dev/urandom | od -An -tx4 | tr -d ' \n' | tr a-f A-F)
BOOT_UUID="${BOOT_ID:0:4}-${BOOT_ID:4:4}"
cat >"$ROOT/etc/fstab" <<EOF
UUID=$ROOT_UUID / ext4 rw,noatime 0 1
UUID=$BOOT_UUID /boot vfat defaults 0 2
EOF
echo "root=UUID=$ROOT_UUID rootfstype=ext4 modules=sd-mod,usb-storage,ext4 rootwait console=tty1 quiet" >"$ROOT/boot/cmdline.txt"

# Boot partition: everything apk put in /boot, except symlinks (FAT has none, and boot -> . would loop)
rm -f boot.img
mkfs.vfat -F 32 -n BOOT -i "$BOOT_ID" -C boot.img $((BOOT_MB * 1024))
find "$ROOT/boot" -mindepth 1 -maxdepth 1 ! -type l -exec mcopy -s -i boot.img {} ::/ \;
rm -rf "${ROOT:?}"/boot/*

# Root partition, filled straight from $ROOT
rm -f root.img
# Contents + 10% for ext4 metadata (inodes, journal) + 200 MiB free space
ROOT_MB=$(( $(du -sm "$ROOT" | cut -f1) * 11 / 10 + 200 ))
IMG_MB=$((BOOT_MB + 1 + ROOT_MB))
truncate -s ${ROOT_MB}M root.img
mkfs.ext4 -q -F -U "$ROOT_UUID" -L root -d "$ROOT" root.img

# Disk image: MBR with the two partitions
rm -f "$IMG"
truncate -s ${IMG_MB}M "$IMG"
sfdisk -q "$IMG" <<EOF
label: dos
start=1MiB, size=${BOOT_MB}MiB, type=c, bootable
start=$((BOOT_MB + 1))MiB, type=83
EOF
dd if=boot.img of="$IMG" bs=1M seek=1 conv=notrunc,sparse status=none
dd if=root.img of="$IMG" bs=1M seek=$((BOOT_MB + 1)) conv=notrunc,sparse status=none
rm -rf boot.img root.img "$ROOT"

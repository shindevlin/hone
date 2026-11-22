#!/usr/bin/env bash
# HONE Max dev kit: bench setup for a Raspberry Pi 5 (CM5 stand-in) on Raspberry Pi OS
# (Bookworm or later, 64-bit Lite). Idempotent. Never touches keys, accounts or the chain.
#   sudo ./setup.sh           packages, groups, udev rules, SPI/I2C on, power-off-on-halt
#   sudo ./setup.sh --build   also builds the RTL-SDR Blog V4 driver, readsb and AIS-catcher
set -euo pipefail

BUILD=0
[[ "${1:-}" == "--build" ]] && BUILD=1
[[ $EUID -eq 0 ]] || { echo "run with sudo" >&2; exit 1; }

USER_NAME="${SUDO_USER:-$(logname 2>/dev/null || echo root)}"
SRC=/opt/hone-devkit/src
mkdir -p "$SRC"

# One package at a time, so a name missing on this Debian release only warns.
PKGS=(git build-essential cmake pkg-config libusb-1.0-0-dev libncurses-dev zlib1g-dev libzstd-dev
      rtl-433 soapysdr-tools libiio-utils gpsd gpsd-clients modemmanager chrony
      i2c-tools sox alsa-utils stress-ng sysstat jq python3 python3-serial esptool
      rpi-eeprom hailo-all)
apt-get update -qq
missing=()
for p in "${PKGS[@]}"; do
  if ! dpkg -s "$p" >/dev/null 2>&1; then
    apt-get install -y -qq "$p" >/dev/null 2>&1 || missing+=("$p")
  fi
done
((${#missing[@]})) && echo "WARN: not installed (name not on this release?): ${missing[*]}" >&2

# SPI (LoRa, CC1101, HaLow HATs) and I2C (sensors, module ID chips) on.
if command -v raspi-config >/dev/null; then
  raspi-config nonint do_spi 0
  raspi-config nonint do_i2c 0
fi

# The CM5 can't suspend; Move mode powers it off. POWER_OFF_ON_HALT=1 makes halt a
# real power-off (about 0.01 W) that the RTC alarm can wake from (bench B1, B2).
if command -v rpi-eeprom-config >/dev/null && ! rpi-eeprom-config | grep -q '^POWER_OFF_ON_HALT=1'; then
  cfg=$(mktemp)
  rpi-eeprom-config | grep -v '^POWER_OFF_ON_HALT=' >"$cfg"
  echo 'POWER_OFF_ON_HALT=1' >>"$cfg"
  rpi-eeprom-config --apply "$cfg" && echo "bootloader: POWER_OFF_ON_HALT=1 (reboot to apply)"
  rm -f "$cfg"
fi

# The kernel's DVB driver grabs RTL2832U dongles; SDR use needs it off.
cat > /etc/modprobe.d/hone-rtlsdr-blacklist.conf <<'EOF'
blacklist dvb_usb_rtl28xxu
blacklist rtl2832
blacklist rtl2830
EOF

# USB access for the SDRs without root (RTL2832U and PlutoSDR).
cat > /etc/udev/rules.d/60-hone-devkit.rules <<'EOF'
SUBSYSTEM=="usb", ATTRS{idVendor}=="0bda", ATTRS{idProduct}=="2838", MODE="0660", GROUP="plugdev"
SUBSYSTEM=="usb", ATTRS{idVendor}=="0456", ATTRS{idProduct}=="b673", MODE="0660", GROUP="plugdev"
EOF
udevadm control --reload-rules && udevadm trigger || true

for g in plugdev dialout i2c spi gpio; do
  getent group "$g" >/dev/null && usermod -aG "$g" "$USER_NAME" || true
done

if ((BUILD)); then
  build() { # name url build-commands...
    local name=$1 url=$2; shift 2
    if [[ -d "$SRC/$name/.git" ]]; then git -C "$SRC/$name" pull -q; else git clone -q --depth 1 "$url" "$SRC/$name"; fi
    (cd "$SRC/$name" && eval "$*")
  }
  # RTL-SDR Blog V4 (R828D) needs the Blog driver branch; it replaces the distro librtlsdr.
  build rtl-sdr-blog https://github.com/rtlsdrblog/rtl-sdr-blog \
    'mkdir -p build && cd build && cmake .. -DINSTALL_UDEV_RULES=ON -DDETACH_KERNEL_DRIVER=ON && make -j4 && make install && ldconfig'
  build readsb https://github.com/wiedehopf/readsb \
    'make -j4 RTLSDR=yes && install -m 755 readsb /usr/local/bin/readsb'
  build AIS-catcher https://github.com/jvde-github/AIS-catcher \
    'mkdir -p build && cd build && cmake .. && make -j4 && make install'
fi

cat <<EOF
Done. Log out and back in for group changes ($USER_NAME).
Check: rtl_test -t, iio_info -s, gpsmon, mmcli -L, i2cdetect -l
EOF

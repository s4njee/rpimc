#!/usr/bin/env bash
# Generate test clips and poster art into docs/spike/fixtures. Run on the desktop:
# encoding 4K HEVC on the Pi takes far too long.
#
#   scripts/make-fixtures.sh            # 30 s clips
#   SECONDS_LONG=60 scripts/make-fixtures.sh
#
# Clips carry an audio track on purpose: Atrium found drop counts are only
# meaningful against a real audio clock. Noise is added so the encoder has
# to spend real bitrate, as a film would.
set -euo pipefail
cd "$(dirname "$0")/.."

dur=${SECONDS_LONG:-30}
clips=fixtures/clips
posters=fixtures/posters
mkdir -p "$clips" "$posters"

ff() { ffmpeg -hide_banner -loglevel error -y "$@"; }

# name size fps codec pixfmt bitrate
make_clip() {
  local name=$1 size=$2 fps=$3 codec=$4 pixfmt=$5 rate=$6
  local out="$clips/$name.mp4"
  if [[ -f $out ]]; then echo "have $out"; return; fi
  echo "making $out"
  local vcodec=(-c:v libx264 -preset veryfast)
  [[ $codec == hevc ]] && vcodec=(-c:v libx265 -preset superfast -tag:v hvc1 -x265-params log-level=error)
  ff -f lavfi -i "testsrc2=size=$size:rate=$fps,noise=alls=10:allf=t" \
     -f lavfi -i "sine=frequency=440:sample_rate=48000" \
     -t "$dur" "${vcodec[@]}" -pix_fmt "$pixfmt" -b:v "$rate" -maxrate "$rate" -bufsize "$rate" \
     -g "$((fps * 2))" -c:a aac -b:a 128k -shortest "$out"
}

# HDR10: PQ/BT.2020 tags plus mastering-display and content-light SEI. The
# picture is an SDR test pattern labelled as HDR, which is enough to check
# that the HDR signal reaches the TV, not how real HDR looks.
make_hdr_clip() {
  local name=$1 fps=$2
  local out="$clips/$name.mkv"
  if [[ -f $out ]]; then echo "have $out"; return; fi
  echo "making $out"
  ff -f lavfi -i "testsrc2=size=3840x2160:rate=$fps,noise=alls=10:allf=t" \
     -f lavfi -i "sine=frequency=440:sample_rate=48000" \
     -t "$dur" -c:v libx265 -preset superfast -pix_fmt yuv420p10le -b:v 40M -maxrate 40M -bufsize 40M \
     -color_primaries bt2020 -color_trc smpte2084 -colorspace bt2020nc -color_range tv \
     -x265-params "log-level=error:keyint=50:hdr10=1:repeat-headers=1:colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc:master-display=G(13250,34500)B(7500,3000)R(34000,16000)WP(15635,16450)L(10000000,1):max-cll=1000,400" \
     -c:a aac -b:a 128k -shortest "$out"
}

make_clip 1080p60_h264       1920x1080 60 h264 yuv420p     12M
make_clip 1080p60_hevc8      1920x1080 60 hevc yuv420p     10M
make_clip 2160p30_hevc10     3840x2160 30 hevc yuv420p10le 40M
make_clip 2160p60_hevc8      3840x2160 60 hevc yuv420p     50M
make_hdr_clip 2160p25_hevc10_hdr10     25
make_hdr_clip 2160p23.976_hevc10_hdr10 24000/1001

if [[ -z $(ls "$posters" 2>/dev/null) ]]; then
  echo "making posters"
  ff -f lavfi -i "gradients=s=400x600:n=4:speed=0.05:r=1" -frames:v 120 -q:v 4 "$posters/%03d.jpg"
fi

du -sh "$clips" "$posters"

#!/usr/bin/env bash
# Generate test clips and poster art into spike/fixtures. Run on the desktop:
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

acceptance=0
case ${1:-} in
  --acceptance) acceptance=1; shift ;;
esac
if (($#)); then
  echo 'usage: make-fixtures.sh [--acceptance]' >&2
  exit 2
fi

dur=${SECONDS_LONG:-30}
clips=${RPIMC_CLIP_DIR:-fixtures/clips}
posters=fixtures/posters
mkdir -p "$clips"
tmp=$(mktemp -d "$clips/.encoding.XXXXXX")
trap 'rm -rf "$tmp"' EXIT

ff() { ffmpeg -hide_banner -loglevel error -y "$@"; }

write_clip() {
  local out=$1
  shift
  local staged="$tmp/${out##*/}"
  ff "$@" "$staged"
  mv "$staged" "$out"
}

# name size fps codec pixfmt bitrate
make_clip() {
  local name=$1 size=$2 fps=$3 codec=$4 pixfmt=$5 rate=$6
  local out="$clips/$name.mp4"
  if [[ -f $out ]]; then echo "have $out"; return; fi
  echo "making $out"
  local vcodec
  case $codec in
    h264) vcodec=(-c:v libx264 -preset veryfast) ;;
    hevc) vcodec=(-c:v libx265 -preset superfast -tag:v hvc1 -x265-params log-level=error) ;;
    vp9) vcodec=(-c:v libvpx-vp9 -deadline realtime -cpu-used 6 -row-mt 1) ;;
  esac
  local numerator=${fps%/*} denominator=1
  if [[ $fps == */* ]]; then denominator=${fps#*/}; fi
  local gop=$(((2 * numerator + denominator / 2) / denominator))
  write_clip "$out" -f lavfi -i "testsrc2=size=$size:rate=$fps,noise=alls=10:allf=t" \
     -f lavfi -i "sine=frequency=440:sample_rate=48000" \
     -t "$dur" "${vcodec[@]}" -pix_fmt "$pixfmt" -b:v "$rate" -maxrate "$rate" -bufsize "$rate" \
     -g "$gop" -c:a aac -b:a 128k -shortest
}

# HDR10: PQ/BT.2020 tags plus mastering-display and content-light SEI. The
# picture is an SDR test pattern labelled as HDR, which is enough to check
# that the HDR signal reaches the TV, not how real HDR looks.
make_hdr_clip() {
  local name=$1 fps=$2
  local out="$clips/$name.mkv"
  if [[ -f $out ]]; then echo "have $out"; return; fi
  echo "making $out"
  write_clip "$out" -f lavfi -i "testsrc2=size=3840x2160:rate=$fps,noise=alls=10:allf=t" \
     -f lavfi -i "sine=frequency=440:sample_rate=48000" \
     -t "$dur" -c:v libx265 -preset superfast -pix_fmt yuv420p10le -b:v 40M -maxrate 40M -bufsize 40M \
     -color_primaries bt2020 -color_trc smpte2084 -colorspace bt2020nc -color_range tv \
     -x265-params "log-level=error:keyint=50:hdr10=1:repeat-headers=1:colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc:master-display=G(13250,34500)B(7500,3000)R(34000,16000)WP(15635,16450)L(10000000,1):max-cll=1000,400" \
     -c:a aac -b:a 128k -shortest
}

make_audio_clip() {
  local name=$1 video=$2
  local out="$clips/$name.mkv"
  if [[ -f $out ]]; then echo "have $out"; return; fi
  echo "making $out"
  # One second per channel in FL, FR, FC, LFE, BL, BR order. A low tone
  # identifies LFE. Every 5.1 track carries the same channel sequence.
  local left='0.16*sin(2*PI*440*t)*lt(mod(t\,2)\,1)'
  local right='0.16*sin(2*PI*550*t)*lt(mod(t+1\,2)\,1)'
  local stereo="aevalsrc=$left|$right:s=48000:c=stereo"
  local surround='' index=0 frequency
  for frequency in 440 550 660 60 770 880; do
    surround+="0.16*sin(2*PI*$frequency*t)*lt(mod(t+6-$index\,6)\,1)|"
    ((index += 1))
  done
  write_clip "$out" -i "$video" \
    -f lavfi -i "$stereo" -f lavfi -i "aevalsrc=${surround%|}:s=48000:c=5.1" \
    -map 0:v:0 -map 1:a -map 2:a -map 2:a -map 2:a -map 2:a -map 2:a \
    -c:v copy -c:a:0 pcm_s16le -c:a:1 pcm_s16le \
    -c:a:2 ac3 -b:a:2 448k -c:a:3 eac3 -b:a:3 640k \
    -c:a:4 dca -b:a:4 1411k -c:a:5 truehd -strict experimental \
    -metadata:s:a:0 'title=PCM stereo' -metadata:s:a:1 'title=PCM 5.1' \
    -metadata:s:a:2 'title=AC-3 5.1' -metadata:s:a:3 'title=E-AC-3 5.1' \
    -metadata:s:a:4 'title=DTS 5.1' -metadata:s:a:5 'title=TrueHD 5.1' \
    -t "$dur" -shortest
}

make_clip 1080p60_h264       1920x1080 60 h264 yuv420p     12M
if ((acceptance)); then
  make_clip 1080p60_vp9       1920x1080 60 vp9  yuv420p      8M
  make_clip 2160p23.976_hevc8 3840x2160 24000/1001 hevc yuv420p 30M
else
  make_clip 1080p60_hevc8    1920x1080 60 hevc yuv420p     10M
  make_clip 2160p30_hevc10   3840x2160 30 hevc yuv420p10le 40M
fi
make_clip 2160p60_hevc8      3840x2160 60 hevc yuv420p     50M
make_hdr_clip 2160p25_hevc10_hdr10     25
make_hdr_clip 2160p23.976_hevc10_hdr10 24000/1001

if ((acceptance)); then
  make_audio_clip "SDR Playback Audio" "$clips/1080p60_h264.mp4"
  make_audio_clip "HDR Playback Audio" "$clips/2160p25_hevc10_hdr10.mkv"
  du -sh "$clips"
  exit
fi

mkdir -p "$posters"
if [[ -z $(ls "$posters" 2>/dev/null) ]]; then
  echo "making posters"
  ff -f lavfi -i "gradients=s=400x600:n=4:speed=0.05:r=1" -frames:v 120 -q:v 4 "$posters/%03d.jpg"
fi

du -sh "$clips" "$posters"

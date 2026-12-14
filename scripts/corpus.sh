set -e
BIN='C:/cs-target/debug/clipsieve.exe'
D=/c/cs-corpus
rm -rf "$D"; mkdir -p "$D"; cd "$D"
FF="ffmpeg -y -hide_banner -loglevel error"

# 4 minute source with distinct scenes and audio
$FF -f lavfi -i "testsrc2=size=640x360:rate=25:duration=240" -f lavfi -i "sine=frequency=440:duration=240" -c:v libx264 -preset ultrafast -crf 32 -c:a aac -shortest source.mp4
# R1: re-encoded full copy
$FF -i source.mp4 -c:v libx264 -preset ultrafast -crf 30 -c:a aac reencode.mp4
# R3: mirrored
$FF -i source.mp4 -vf hflip -c:v libx264 -preset ultrafast -crf 32 -c:a aac hflip.mp4
# R2: cropped
$FF -i source.mp4 -vf "crop=iw*0.85:ih*0.85" -c:v libx264 -preset ultrafast -crf 32 -c:a aac crop.mp4
# R5: 30s excerpt from 90s in, re-encoded
$FF -ss 90 -t 30 -i source.mp4 -c:v libx264 -preset ultrafast -crf 32 -c:a aac clip30.mp4
# R5: 90s excerpt from 100s in
$FF -ss 100 -t 90 -i source.mp4 -c:v libx264 -preset ultrafast -crf 32 -c:a aac clip90.mp4
# R5 without audio: 20s excerpt
$FF -ss 60 -t 20 -i source.mp4 -an -c:v libx264 -preset ultrafast -crf 32 noaudio20.mp4
# negative control
$FF -f lavfi -i "smptebars=size=640x360:rate=25:duration=240" -f lavfi -i "sine=frequency=880:duration=240" -c:v libx264 -preset ultrafast -crf 32 -c:a aac unrelated.mp4
ls -la *.mp4 | awk '{print $9, $5}'
rm -f cfg.toml clipsieve.db*
echo "=== SCAN ==="
"$BIN" --config cfg.toml scan "$D" 2>&1 | tail -3
echo ""
echo "=== COMPARE ==="
"$BIN" --config cfg.toml compare 2>&1 | tail -3
echo "=== REPORT ==="
"$BIN" --config cfg.toml report 2>&1 | head -40

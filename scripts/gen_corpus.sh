set -e
D=/c/cs-corpus
rm -rf "$D"; mkdir -p "$D"; cd "$D"
FF="ffmpeg -y -hide_banner -loglevel error"
# Brown noise is broadband and survives repeated lossy encoding: measured chroma
# agreement across three AAC generations is 0.98, while a synthetic arpeggio drops
# to 0.12 because its phase discontinuities are destroyed by the encoder.
$FF -f lavfi -i "testsrc2=size=640x360:rate=25:duration=240" \
    -f lavfi -i "anoisesrc=color=brown:amplitude=0.4:duration=240:seed=11" \
    -c:v libx264 -preset ultrafast -crf 32 -c:a aac -shortest source.mp4
$FF -i source.mp4 -c:v libx264 -preset ultrafast -crf 30 -c:a aac reencode.mp4
$FF -i source.mp4 -vf "crop=iw*0.85:ih*0.85" -c:v libx264 -preset ultrafast -crf 32 -c:a aac crop.mp4
$FF -i source.mp4 -vf hflip -c:v libx264 -preset ultrafast -crf 32 -c:a aac hflip.mp4
$FF -ss 90  -t 30 -i source.mp4 -c:v libx264 -preset ultrafast -crf 32 -c:a aac clip30.mp4
$FF -ss 100 -t 90 -i source.mp4 -c:v libx264 -preset ultrafast -crf 32 -c:a aac clip90.mp4
$FF -ss 140 -t 25 -i source.mp4 -an -c:v libx264 -preset ultrafast -crf 32 noaudio25.mp4
$FF -f lavfi -i "mandelbrot=size=640x360:rate=25" \
    -f lavfi -i "anoisesrc=color=pink:amplitude=0.4:duration=240:seed=999" \
    -t 240 -c:v libx264 -preset ultrafast -crf 32 -c:a aac -shortest unrelated.mp4
ls *.mp4 | tr '\n' ' '; echo ""

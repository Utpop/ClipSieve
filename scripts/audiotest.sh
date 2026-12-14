set -e
D=/c/cs-audiotest
rm -rf "$D"; mkdir -p "$D"; cd "$D"
FF="ffmpeg -y -hide_banner -loglevel error"
# A four note arpeggio repeating every two seconds: crisp, stable harmonics.
$FF -f lavfi -i "aevalsrc=0.3*sin(2*PI*(220+110*floor(t*2-floor(t*2/4)*4))*t):s=44100:d=30" -c:a aac gen1.m4a
$FF -i gen1.m4a -c:a aac gen2.m4a
$FF -i gen2.m4a -c:a aac gen3.m4a
for f in gen1 gen2 gen3; do
  $FF -i $f.m4a -ac 1 -ar 11025 -c:a pcm_s16le $f.wav
done
ls -la *.wav | awk '{print $9, $5}'

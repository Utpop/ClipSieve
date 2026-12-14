set -e
D=/c/cs-audiobeds
rm -rf "$D"; mkdir -p "$D"; cd "$D"
FF="ffmpeg -y -hide_banner -loglevel error"
# Candidate beds, each 20 s, evaluated over three AAC generations.
gen() {
  name=$1; shift
  $FF "$@" -c:a aac -b:a 128k $name-1.m4a
  $FF -i $name-1.m4a -c:a aac -b:a 128k $name-2.m4a
  $FF -i $name-2.m4a -c:a aac -b:a 128k $name-3.m4a
  for g in 1 2 3; do $FF -i $name-$g.m4a -ac 1 -ar 11025 -c:a pcm_s16le $name-$g.wav; done
}
gen pink  -f lavfi -i "anoisesrc=color=pink:amplitude=0.4:duration=20:seed=7"
gen brown -f lavfi -i "anoisesrc=color=brown:amplitude=0.4:duration=20:seed=7"
gen chord -f lavfi -i "aevalsrc=0.2*sin(2*PI*220*t)+0.2*sin(2*PI*277.18*t)+0.2*sin(2*PI*329.63*t):s=44100:d=20"
gen sweep -f lavfi -i "aevalsrc=0.4*sin(2*PI*(110*2^(t/2))):s=44100:d=20"
gen arp   -f lavfi -i "aevalsrc=0.3*sin(2*PI*(220+110*(t-floor(t)*1))*t):s=44100:d=20"
ls *.wav | tr '\n' ' '; echo ""

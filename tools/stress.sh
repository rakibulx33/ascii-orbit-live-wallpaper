#!/bin/sh
# Spawn harmless, named demo threats so ascii-orbit has something to fight.
# Everything stops after SECS (default 60) or on Ctrl-C.
#
#   tools/stress.sh cpu [N]        N busy loops            -> HOG ships
#   tools/stress.sh mem [MB]       hold MB of RAM          -> LEECH ship
#   tools/stress.sh zombie [N]     N unreaped children     -> ZOMBIE derelicts
#   tools/stress.sh listen [PORT]  listen on 0.0.0.0:PORT  -> INTRUDER
#   tools/stress.sh io             write/read a temp file  -> MINER
#   tools/stress.sh all            all of the above
# env SECS=90 to change the duration.
set -eu
SECS=${SECS:-60}
PY=$(command -v python3) || { echo "needs python3"; exit 1; }
pids=""
spawn() { # name, python code
    "$PY" -c "import ctypes,sys,time,os,socket
ctypes.CDLL(None).prctl(15, b'$1', 0, 0, 0)
end=time.time()+$SECS
$2" & pids="$pids $!"
}
cpu() { i=0; while [ "$i" -lt "${1:-2}" ]; do spawn cpu-burner "while time.time()<end: pass"; i=$((i+1)); done; }
mem() { spawn mem-balloon "b=bytearray(${1:-1500}*1024*1024)
for i in range(0,len(b),4096): b[i]=1
time.sleep(max(0,end-time.time()))"; }
zombie() { spawn zombie-maker "
for _ in range(${1:-3}):
    if os.fork()==0: os._exit(0)
time.sleep(max(0,end-time.time()))"; }
listen() { spawn rogue-listen "s=socket.socket(); s.setsockopt(socket.SOL_SOCKET,socket.SO_REUSEADDR,1)
s.bind(('0.0.0.0',${1:-9999})); s.listen(); time.sleep(max(0,end-time.time()))"; }
io() { spawn disk-miner "import tempfile
f=tempfile.NamedTemporaryFile(); blk=os.urandom(1<<20)
while time.time()<end:
    for _ in range(64): f.write(blk)
    f.flush(); os.fsync(f.fileno()); f.seek(0); f.truncate()"; }
trap 'kill $pids 2>/dev/null; exit 0' INT TERM
case "${1:-}" in
    cpu) cpu "${2:-2}" ;; mem) mem "${2:-1500}" ;; zombie) zombie "${2:-3}" ;;
    listen) listen "${2:-9999}" ;; io) io ;;
    all) cpu 3; mem 1500; zombie 3; listen 9999; io ;;
    *) sed -n '2,12p' "$0"; exit 1 ;;
esac
echo "running for ${SECS}s:$pids"
wait

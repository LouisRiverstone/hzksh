[ -d / ] && echo dir
[ -f /nonexistent ] || echo nofile
[ abc = abc ] && echo eq
[ abc != abd ] && echo ne
[ -z "" ] && echo empty
[ -n x ] && echo nonempty
[ 10 -gt 9 ] && echo gt
test 1 -le 1 && echo le
[ ! -e /nonexistent ] && echo notexists

set -- a "b c" d
echo $#
echo "$1|$2|$3"
shift
echo "$#:$1"
for a in "$@"; do echo "<$a>"; done
set -- x y
echo "$*"

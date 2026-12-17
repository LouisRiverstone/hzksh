for f in a.txt b.rs Makefile x.tar.gz; do
  case $f in
    *.txt) echo "$f text" ;;
    *.rs|*.go) echo "$f code" ;;
    [Mm]akefile) echo "$f make" ;;
    *) echo "$f other" ;;
  esac
done

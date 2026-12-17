for x in a b c; do printf '%s,' "$x"; done; echo
i=0
while [ $i -lt 3 ]; do i=$((i + 1)); printf '%s ' $i; done; echo
until [ $i -eq 0 ]; do i=$((i - 1)); done; echo "i=$i"
for x in 1 2 3 4 5; do
  [ $x -eq 2 ] && continue
  [ $x -eq 4 ] && break
  echo "x=$x"
done

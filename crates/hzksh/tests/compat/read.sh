printf 'one 1\ntwo 2\nthree 3\n' | while read name num; do
  echo "$num:$name"
done
IFS=: read a b c <<END
x:y:z
END
echo "$c$b$a"

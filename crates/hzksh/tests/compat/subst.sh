d=$(echo inner $(echo nested))
echo "$d"
n=$(printf 'a\nb\n' | wc -l)
echo $n
echo "`echo backticks`"
v=$(exit 4); echo "status=$?"

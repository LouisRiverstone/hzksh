greet() { echo "hello $1 ($#)"; return 3; }
greet world x
echo "status=$?"
count() { n=0; for _ in "$@"; do n=$((n + 1)); done; echo $n; }
count a "b c" d
outer() { inner() { echo inner; }; inner; }
outer

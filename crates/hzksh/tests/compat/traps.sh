trap 'echo bye' EXIT
echo start
f() { return 1; }
f || echo failed

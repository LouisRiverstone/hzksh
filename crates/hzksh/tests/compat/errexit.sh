set -e
echo before
false || true
if false; then echo no; fi
echo after
false
echo never

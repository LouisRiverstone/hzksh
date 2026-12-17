printf '3\n1\n2\n' | sort | head -n 2
false | true; echo "pipe=$?"
true | false; echo "pipe=$?"
echo x | { read v; echo "read=$v"; }
! false; echo "not=$?"
true && echo and || echo or
false && echo and || echo or

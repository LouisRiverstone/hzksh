x=outer
(x=inner; echo "in $x")
echo "out $x"
(exit 7); echo "status=$?"
{ echo group; x=changed; }
echo "$x"

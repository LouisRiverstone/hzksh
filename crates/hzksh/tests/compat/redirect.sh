f=${TMPDIR:-/tmp}/hzksh-compat-$$
echo one > "$f"
echo two >> "$f"
cat < "$f"
echo err 2>/dev/null >&2
ls /nonexistent-dir 2>/dev/null || echo "missing"
{ echo a; echo b >&2; } 2>&1 | sort
rm -f "$f"

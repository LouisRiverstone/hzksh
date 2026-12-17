path=/usr/local/lib/file.tar.gz
echo "${path#*/}" "${path##*/}" "${path%.*}" "${path%%.*}"
unset missing
echo "${missing:-default}" "${missing-other}" "${#path}"
x=; echo "[${x:-empty}]" "[${x-set}]"
: ${y:=assigned}; echo "$y"
echo "${path:+has}"

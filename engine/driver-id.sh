# driver-id.sh <build folder> <name>: gives the driver a build id of its own (stored shaders belong to one id).
W=D:/UpgradeGTa-work; U=/d/UpgradeGTa-work
export PYTHONPATH="$W/tools/py" TEMP=$W/tmp TMP=$W/tmp
export PATH=$U/tools/clang/bin:$U/tools/flex:$U/tools/ninja-again:$PATH
ID=$(echo -n "$2" | sha1sum | cut -c1-40); cd $U/mesa/mesa-26.3.3 && python $W/tools/py/meson.py configure $1 -Dradv-build-id=$ID && echo "$2 = $ID"

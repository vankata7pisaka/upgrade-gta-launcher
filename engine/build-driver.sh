# Builds our version of the AMD driver the engine brings along (Mesa 26.3.3 + patches/windows/mesa.patch + mesa-upgrade.py).
# build-driver.sh setup <build folder> <build id of 40 hex digits> | build-driver.sh make <build folder> [jobs]
W=D:/UpgradeGTa-work; U=/d/UpgradeGTa-work
V=E:/UpgradeGTa/tools/VSBuildTools/VC/Tools/MSVC/14.44.35207; K="C:/Program Files (x86)/Windows Kits/10"; S=10.0.26100.0
export INCLUDE="$V/include;$K/Include/$S/ucrt;$K/Include/$S/um;$K/Include/$S/shared;$K/Include/$S/winrt;$K/Include/$S/cppwinrt"
export LIB="$V/lib/x64;$K/Lib/$S/ucrt/x64;$K/Lib/$S/um/x64"
export WINDRES=llvm-rc
export PYTHONPATH="$W/tools/py" TEMP=$W/tmp TMP=$W/tmp CC=clang-cl CXX=clang-cl CC_LD=lld-link CXX_LD=lld-link AR=llvm-lib
export PATH=$U/tools/clang/bin:$U/tools/glslang/bin:$U/tools/flex:$U/tools/ninja-again:$PATH
cd $U/mesa/mesa-26.3.3 || exit 1
case $1 in
setup)
  python $W/tools/py/meson.py setup $2 -Dradv-build-id=$3 --wrap-mode=nodownload --buildtype release -Db_ndebug=true \
    -Dvulkan-drivers=amd -Dgallium-drivers= -Dplatforms=windows -Dllvm=disabled -Dgles1=disabled -Dgles2=disabled \
    -Dopengl=false -Degl=disabled -Dvideo-codecs= -Dvulkan-layers= -Dtools= -Dspirv-tools=disabled \
    -Dc_args=-march=x86-64-v3 -Dcpp_args=-march=x86-64-v3 -Db_vscrt=md --prefix $W/mesa/inst ;;
make)
  cmd.exe //v:on //c "start /low /b /wait ninja -C $2 -j ${3:-5} & exit !errorlevel!" ;;
esac

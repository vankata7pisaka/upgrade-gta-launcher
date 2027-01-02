# Runs unit tests of our engine for AMD cards. Low priority, the same tools and flags as build-amd.sh.
# test-amd.sh <jobs> <package> <test name part>...
W=D:/UpgradeGTa-work; U=/d/UpgradeGTa-work; J=$1; P=$2; shift 2
unset RUSTUP_HOME RUSTUP_TOOLCHAIN
export CARGO_HOME=$W/cargo CARGO_TARGET_DIR=${TARGET_DIR:-$W/target} TEMP=$W/tmp TMP=$W/tmp RUSTC=$W/tools/rustc-again/rustc.exe
export CC_x86_64_pc_windows_msvc=clang-cl CXX_x86_64_pc_windows_msvc=clang-cl
export PATH=$U/tools/rust/bin:$U/tools/clang/bin:$U/tools/glslang/bin:$PATH
export RUSTFLAGS="${RUSTFLAGS:--C target-cpu=x86-64-v3}"
T=--lib; [ "$P" = pengvin ] && T=--bins # the program has no library part
cd /e/UpgradeGTa/engine/amd || exit 1
cmd.exe //v:on //c "start /low /b /wait cargo test --offline --locked --release --target x86_64-pc-windows-msvc -p $P $T -j $J -- $* & exit !errorlevel!" 2>&1 | grep -vE "^\s+(Compiling|Fresh|Downloaded)"
exit ${PIPESTATUS[0]}

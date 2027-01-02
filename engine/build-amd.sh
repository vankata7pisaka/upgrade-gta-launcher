# Builds our engine for AMD cards (the fork of WingVIn in engine/amd). Idle priority, so the PC stays usable.
# build-amd.sh [jobs] [extra cargo arguments]
W=D:/UpgradeGTa-work; U=/d/UpgradeGTa-work; J=${1:-6}; shift
unset RUSTUP_HOME RUSTUP_TOOLCHAIN
export CARGO_HOME=$W/cargo CARGO_TARGET_DIR=${TARGET_DIR:-$W/target} TEMP=$W/tmp TMP=$W/tmp RUSTC=$W/tools/rustc-again/rustc.exe
export CC_x86_64_pc_windows_msvc=clang-cl CXX_x86_64_pc_windows_msvc=clang-cl
export PATH=$U/tools/rust/bin:$U/tools/clang/bin:$U/tools/glslang/bin:$PATH
export RUSTFLAGS="${RUSTFLAGS:--C target-cpu=x86-64-v3}"
cd /e/UpgradeGTa/engine/amd || exit 1
date +%T
build() { cmd.exe //v:on //c "start /low /b /wait cargo build --offline --locked --release --target x86_64-pc-windows-msvc $* & exit !errorlevel!" 2>&1 | grep -vE "^\s+(Compiling|Fresh|Downloaded)"; return ${PIPESTATUS[0]}; }
build -p pengvin -j $J $* && build -p cheat-menu -j $J
R=$?
date +%T
ls -la --time-style=+%T $U/target/x86_64-pc-windows-msvc/release/{pengvin.exe,cheat_menu.dll} 2>/dev/null
exit $R

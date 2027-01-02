# Builds the launcher (its page and its program) with the Rust in the work folder on D:. Low priority.
# build-launcher.sh [jobs] [test]
W=D:/UpgradeGTa-work; U=/d/UpgradeGTa-work; J=${1:-5}
unset RUSTUP_HOME RUSTUP_TOOLCHAIN
export CARGO_HOME=E:/UpgradeGTa/tools/cargo CARGO_TARGET_DIR=$W/target-launcher TEMP=$W/tmp TMP=$W/tmp RUSTC=$W/tools/rustc-again/rustc.exe
export PATH=$U/tools/rust/bin:/e/UpgradeGTa/tools/npm-global:$PATH
export VODKA_BUILD_ID=upgrade-gta-$(date +%Y%m%d-%H%M)
date +%T
cd /e/UpgradeGTa/src/launcher || exit 1
pnpm.cmd build 2>&1 | tail -12; [ ${PIPESTATUS[0]} = 0 ] || { echo "page failed"; exit 1; }
cd src-tauri || exit 1
run() { cmd.exe //v:on //c "start /low /b /wait cargo $* & exit !errorlevel!" 2>&1 | grep -vE "^\s+(Compiling|Fresh|Downloaded)"; return ${PIPESTATUS[0]}; }
if [ "$2" = test ]; then run test --offline --locked --release -j $J || { echo "tests failed"; exit 1; }; fi
run build --offline --locked --release -j $J; R=$?
date +%T
ls -la --time-style=+%T $U/target-launcher/release/*.exe 2>/dev/null
exit $R

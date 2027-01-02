# Builds the online mod (client DLL) with the Rust in the work folder on D:. Low priority. build-mod.sh [jobs] [test]
W=D:/UpgradeGTa-work; U=/d/UpgradeGTa-work; J=${1:-4}
unset RUSTUP_HOME RUSTUP_TOOLCHAIN
export CARGO_HOME=E:/UpgradeGTa/tools/cargo CARGO_TARGET_DIR=$W/target-mod TEMP=$W/tmp TMP=$W/tmp RUSTC=$W/tools/rustc-again/rustc.exe
export PATH=$U/tools/rust/bin:$PATH
cd /e/UpgradeGTa/coop/story-coop || exit 1
run() { cmd.exe //v:on //c "start /low /b /wait cargo $* & exit !errorlevel!" 2>&1 | grep -vE "^\s+(Compiling|Fresh|Downloaded)"; return ${PIPESTATUS[0]}; }
date +%T
# The tests first: they leave a test build of the DLL behind.
if [ "$2" = test ]; then run test --offline --locked --release -p revived -j $J || { echo "tests failed"; exit 1; }; fi
run build --offline --locked --release -p revived --lib -j $J; R=$?
date +%T; ls -la --time-style=+%T $U/target-mod/release/revived.dll 2>/dev/null
exit $R

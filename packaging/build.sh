#!/bin/sh
# Builds what a release consists of, for one processor:
#
#   packaging/build.sh [target] [output folder]
#
# The usual target is x86_64-unknown-linux-musl, which gives one static file that runs on any Linux. It needs
# `rustup target add x86_64-unknown-linux-musl` and musl-gcc (Debian and Ubuntu: musl-tools, Arch: musl).
# An aarch64 build is made on an aarch64 machine. A gnu target works as well, but the result then needs a glibc at
# least as new as the one here.

set -eu
cd "$(dirname "$0")/.."
root=$PWD

target=${1:-$(uname -m)-unknown-linux-musl}
out=${2:-$root/target/dist}
name=$(sed -n 's/^name = "\(.*\)"/\1/p' crates/cli/Cargo.toml | head -n 1)
version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)
cpu=${target%%-*}
case $cpu in
x86_64) deb_cpu=amd64 ;;
aarch64) deb_cpu=arm64 ;;
*) echo "build.sh: no packages for $cpu" >&2 && exit 1 ;;
esac

export CARGO_PROFILE_RELEASE_LTO=fat CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1
export SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-$(git log -1 --format=%ct 2>/dev/null || date +%s)}"
# Messages of a crash name source files. They need not tell whose computer this was built on.
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo --remap-path-prefix=$HOME=/home --remap-path-prefix=$root=/rewind"
export CFLAGS="${CFLAGS:-} -ffile-prefix-map=$HOME=/home"
cargo build --release --locked -p "$name" --target "$target"
program=${CARGO_TARGET_DIR:-target}/$target/release/$name

work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
base=$name-$version-$cpu-linux
files=$work/$base
mkdir -p "$files/completions" "$out"
cp "$program" LICENSE NOTICE README.md "$files/"
"$program" man >"$files/$name.1"
"$program" completions bash >"$files/completions/$name.bash"
"$program" completions fish >"$files/completions/$name.fish"
"$program" completions zsh >"$files/completions/_$name"
python3 packaging/licenses.py "$name" "$target" >"$files/THIRD-PARTY-LICENSES.txt"

# The same input gives the same archive: fixed order, owner and times.
pack() { # folder archive entries...
	folder=$1 archive=$2
	shift 2
	tar -C "$folder" --sort=name --owner=0 --group=0 --numeric-owner --mtime="@$SOURCE_DATE_EPOCH" -cf - "$@" |
		gzip -9n >"$archive"
}
pack "$work" "$out/$base.tar.gz" "$base"

# A Debian package is an `ar` archive with two tar files, so no Debian tools are needed.
tree=$work/data
doc=$tree/usr/share/doc/$name
mkdir -p "$tree/usr/bin" "$tree/usr/share/man/man1" "$tree/usr/share/bash-completion/completions" \
	"$tree/usr/share/fish/vendor_completions.d" "$tree/usr/share/zsh/vendor-completions" "$doc" "$work/control"
cp "$program" "$tree/usr/bin/"
gzip -9nc "$files/$name.1" >"$tree/usr/share/man/man1/$name.1.gz"
cp "$files/completions/$name.bash" "$tree/usr/share/bash-completion/completions/$name"
cp "$files/completions/$name.fish" "$tree/usr/share/fish/vendor_completions.d/"
cp "$files/completions/_$name" "$tree/usr/share/zsh/vendor-completions/"
cp LICENSE "$doc/copyright"
cp README.md NOTICE "$files/THIRD-PARTY-LICENSES.txt" "$doc/"
find "$tree" -type d -exec chmod 755 {} +
find "$tree" -type f -exec chmod 644 {} +
chmod 755 "$tree/usr/bin/$name"
cat >"$work/control/control" <<END
Package: $name
Version: $version
Architecture: $deb_cpu
Maintainer: ${MAINTAINER:-unknown <unknown@localhost>}
Installed-Size: $(du -sk "$tree" | cut -f1)
Depends: bubblewrap (>= 0.11), ca-certificates
Section: devel
Priority: optional
Description: $(sed -n 's/^ *about = "\(.*\)",$/\1/p' crates/cli/src/args.rs | head -n 1)
END
echo 2.0 >"$work/debian-binary"
pack "$work/control" "$work/control.tar.gz" ./control
pack "$tree" "$work/data.tar.gz" ./usr
deb=$out/${name}_${version}_$deb_cpu.deb
rm -f "$deb"
(cd "$work" && ar rcD "$deb" debian-binary control.tar.gz data.tar.gz)

echo "$version" >"$out/VERSION"
(cd "$out" && sha256sum "$base.tar.gz" "$(basename "$deb")" >"SHA256SUMS.$cpu" && cat SHA256SUMS.* >SHA256SUMS)
ls -l "$program" "$out"

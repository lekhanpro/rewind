#!/bin/sh
# Tries install.sh with a made-up release around a real program, in a home folder of its own:
#
#   sh packaging/test-install.sh target/debug/rewind

set -eu
program=$(realpath "$1")
script=$(realpath "$(dirname "$0")/../install.sh")
name=$(sed -n 's/^name=//p' "$script")
version=$("$program" --version | cut -d' ' -f2)
cpu=$(uname -m)
work=$(mktemp -d)
server=''
trap '[ -z "$server" ] || kill "$server"; rm -rf -- "$work"' EXIT

export HOME="$work/home" SHELL=/bin/sh
unset XDG_DATA_HOME XDG_CONFIG_HOME
mkdir "$HOME"

# $1 is a folder, $2 the version. A version other than the real one gets a program that only says its version.
release() {
	base=$name-$2-$cpu-linux
	mkdir -p "$1" "$work/$base/completions"
	if [ "$2" = "$version" ]; then
		cp "$program" "$work/$base/$name"
	else
		printf '#!/bin/sh\necho %s %s\n' "$name" "$2" >"$work/$base/$name"
		chmod +x "$work/$base/$name"
	fi
	"$program" man >"$work/$base/$name.1"
	"$program" completions bash >"$work/$base/completions/$name.bash"
	"$program" completions fish >"$work/$base/completions/$name.fish"
	"$program" completions zsh >"$work/$base/completions/_$name"
	tar -C "$work" -czf "$1/$base.tar.gz" "$base"
	(cd "$1" && sha256sum "$base.tar.gz" >SHA256SUMS)
	echo "$2" >"$1/VERSION"
}

ok() { echo "ok    $*"; }
bad() {
	echo "FAIL  $*" >&2
	cat "$work/said" >&2
	exit 1
}
# What the script says is kept for the next check.
runs() { sh "$script" "$@" >"$work/said" 2>&1 || bad "install.sh $*"; }
refuses() { if sh "$script" "$@" >"$work/said" 2>&1; then bad "install.sh $* should have failed"; fi; }
says() { grep -q -- "$1" "$work/said" || bad "expected: $1"; }
clean() { [ -z "$(find "$HOME" -type f)" ] || bad "files are left: $(find "$HOME" -type f)"; }
bin=$HOME/.local/bin/$name

release "$work/one" "$version"
refuses
says "does not know where the releases are"
refuses --nonsense
says "unknown option"
refuses --version
says "needs a value"
refuses --uninstall
says "nothing here was installed"
refuses --from http://example.invalid
says "not an https address"
refuses --from "$work/one" --version '../../x'
says "is not a version"
clean
ok "mistakes change nothing"

cp -R "$work/one" "$work/broken"
echo x >>"$work/broken/$name-$version-$cpu-linux.tar.gz"
refuses --from "$work/broken"
says "does not match its checksum"
: >"$work/broken/SHA256SUMS"
refuses --from "$work/broken"
says "no checksum"
clean
ok "a damaged download is refused"

mkdir -p "$HOME/.local/bin"
echo theirs >"$bin"
refuses --from "$work/one"
says "did not install"
[ "$(cat "$bin")" = theirs ] || bad "another program was replaced"
rm "$bin"
ok "another program of the same name is left alone"

runs --from "$work/one"
says "export PATH="
says "$name setup"
"$bin" --version | grep -q "$version" || bad "the program does not run"
[ -s "$HOME/.local/share/man/man1/$name.1" ] || bad "no manual"
runs --from "$work/one"
says "already installed"
if "$bin" update >"$work/said" 2>&1; then bad "an update without a source"; fi
says "from a folder"
echo keep >"$HOME/.local/share/$name/session"
runs --uninstall
says "sessions are still"
rm "$HOME/.local/share/$name/session"
clean
ok "install and uninstall"

mkdir -p "$HOME/.local/bin"
chmod 500 "$HOME/.local/bin"
if [ "$(id -u)" != 0 ]; then
	refuses --from "$work/one"
	says "cannot write $bin"
	chmod 700 "$HOME/.local/bin"
	runs --uninstall
	clean
	ok "a folder that cannot be written to"
fi
chmod 700 "$HOME/.local/bin"

# The same layout as the downloads of a GitHub release.
site=$work/site
mkdir -p "$site/latest" "$site/download"
release "$site/download/v$version" "$version"
ln -s "../download/v$version" "$site/latest/download"
port=$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
python3 -m http.server "$port" --bind 127.0.0.1 --directory "$site" >/dev/null 2>&1 &
server=$!
from=http://127.0.0.1:$port
for _ in 1 2 3 4 5 6 7 8 9 10; do
	python3 -c "import urllib.request; urllib.request.urlopen('$from')" 2>/dev/null && break
	sleep 0.3
done
runs --from "$from" --to "$HOME/my tools"
bin="$HOME/my tools/$name"
[ -x "$bin" ] || bad "--to was not followed"
"$bin" update --check >"$work/said" 2>&1 || bad "update --check"
says "newest version"
release "$site/download/v99.0.0" 99.0.0
rm "$site/latest/download"
ln -s ../download/v99.0.0 "$site/latest/download"
"$bin" update --check >"$work/said" 2>&1 || bad "update --check"
says "99.0.0 is there"
"$bin" update >"$work/said" 2>&1 || bad "update"
says "is now 99.0.0"
"$bin" --version | grep -q 99.0.0 || bad "still the old one"
runs --version "$version"
"$bin" --version | grep -q "$version" || bad "going back to a version"
runs --uninstall
clean
ok "download, update, another version"

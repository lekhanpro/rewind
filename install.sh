#!/bin/sh
# Installs, updates or removes Rewind for the current user. Never uses sudo and changes nothing outside your home folder.
#
#   sh install.sh                   the newest version, into ~/.local/bin
#   sh install.sh --version 0.1.0   this version
#   sh install.sh --to FOLDER       put the program into another folder
#   sh install.sh --from PLACE      take the files from a folder, or from another https address
#   sh install.sh --check           only say whether there is a newer version
#   sh install.sh --uninstall       remove what this script installed; sessions and settings stay
#
# Every download is compared with the checksums of its release. That finds damaged or mixed up files. It does not
# protect against somebody who can change the release itself, because the checksums come from the same place.

set -eu

name=rewind
# Filled in when a release is made.
releases=''

say() { printf '%s\n' "$*"; }
fail() {
	printf '%s: %s\n' "install.sh" "$*" >&2
	exit 1
}

usage() { sed -n '2,/^$/s/^# \{0,1\}//p' "$0" 2>/dev/null || say "Options: --version, --to, --from, --check, --uninstall"; }

fetch() { # what where
	case $1 in
	https://* | http://127.0.0.1:* | http://localhost:*) ;;
	*) fail "$1 is not an https address" ;;
	esac
	if command -v curl >/dev/null 2>&1; then
		curl -fsSL --retry 2 --connect-timeout 20 -o "$2" -- "$1"
	elif command -v wget >/dev/null 2>&1; then
		wget -q -T 20 -O "$2" -- "$1"
	else
		fail "neither curl nor wget is installed"
	fi || fail "cannot download $1. Is there a connection, and is the release public? Files you downloaded yourself can \
be used with: --from FOLDER"
}

# A file of a release, into the temporary folder.
get() { # version-or-latest file
	if [ -d "$from" ]; then
		[ -f "$from/$2" ] || fail "there is no $2 in $from"
		cp -- "$from/$2" "$temp/$2"
	elif [ "$1" = latest ]; then
		fetch "$from/latest/download/$2" "$temp/$2"
	else
		fetch "$from/download/v$1/$2" "$temp/$2"
	fi
}

is_version() {
	case $1 in
	'' | *[!0-9A-Za-z.+-]* | [!0-9]*) return 1 ;;
	esac
}

listed() { [ -f "$receipt" ] && grep -Fqx -- "file $1" "$receipt"; }

put() { # source target mode
	# In one step, so that a running program and an interrupted update are both fine.
	if ! { mkdir -p -- "$(dirname -- "$2")" && cp -- "$1" "$2.new" && chmod "$3" "$2.new" && mv -f -- "$2.new" "$2"; }; then
		rm -f -- "$2.new"
		fail "cannot write $2. Run this again when that is solved, or take everything back with --uninstall."
	fi
}

uninstall() {
	[ -f "$receipt" ] || fail "nothing here was installed by this script ($receipt is missing)"
	while read -r kind file; do
		[ "$kind" = file ] || continue
		if [ -f "$file" ] || [ -L "$file" ]; then
			rm -f -- "$file"
			say "Removed $file"
		fi
	done <"$receipt"
	rm -f -- "$receipt"
	say
	say "Your sessions are still in $data, and settings in ${XDG_CONFIG_HOME:-$HOME/.config}/$name."
	say "Delete those folders too if you do not want them any more. Keys that you gave to $name are in the key store of your"
	say "desktop, or in the settings folder where there is none."
}

main() {
	from=$releases version='' check='' remove=''
	[ -n "${HOME:-}" ] || fail "HOME is not set"
	to=$HOME/.local/bin
	share=${XDG_DATA_HOME:-$HOME/.local/share}
	data=$share/$name
	receipt=$data/installed
	if [ -f "$receipt" ]; then
		# An update goes where the first one went, and comes from the same place.
		old=$(sed -n 's/^from //p' "$receipt" | head -n 1)
		[ -z "$old" ] || from=$old
		old=$(sed -n "s|^file \\(/.*\\)/$name\$|\\1|p" "$receipt" | head -n 1)
		[ -z "$old" ] || to=$old
	fi

	while [ $# -gt 0 ]; do
		case $1 in
		--version | --to | --from)
			[ $# -gt 1 ] && [ -n "$2" ] || fail "$1 needs a value"
			case $1 in
			--version) version=${2#v} ;;
			--to) to=$2 ;;
			--from) from=${2%/} ;;
			esac
			shift
			;;
		--check) check=1 ;;
		--uninstall) remove=1 ;;
		-h | --help)
			usage
			return
			;;
		*) fail "unknown option $1; there are --version, --to, --from, --check and --uninstall" ;;
		esac
		shift
	done
	if [ -n "$remove" ]; then
		uninstall
		return
	fi

	[ "$(uname -s)" = Linux ] || fail "$name runs on Linux only. On Windows it works inside WSL 2."
	case $(uname -m) in
	x86_64 | amd64) cpu=x86_64 ;;
	aarch64 | arm64) cpu=aarch64 ;;
	*) fail "there is no build for $(uname -m). It can be built from source with cargo." ;;
	esac
	[ -n "$from" ] || fail "this copy of the script does not know where the releases are, as it did not come with one. \
Build $name from source instead, in the folder of this script: cargo install --locked --path crates/cli. If you have the \
files of a release, name their place with --from."
	command -v sha256sum >/dev/null 2>&1 || fail "sha256sum is missing, and nothing is installed unchecked"
	case $to in
	/*) ;;
	*) to=$PWD/$to ;;
	esac

	temp=$(mktemp -d)
	trap 'rm -rf -- "$temp"' EXIT
	trap 'exit 130' INT
	trap 'exit 143' TERM HUP

	program=$to/$name
	now=''
	if listed "$program" && [ -x "$program" ]; then
		now=$("$program" --version 2>/dev/null | sed -n "s/^$name //p") || now=''
	fi
	if [ -z "$version" ]; then
		get latest VERSION
		version=$(head -n 1 "$temp/VERSION")
	fi
	is_version "$version" || fail "\"$version\" is not a version"
	if [ -n "$check" ]; then
		if [ "$now" = "$version" ]; then
			say "This is the newest version, $version."
		else
			say "Version $version is there${now:+, and this is $now}. To get it: $name update"
		fi
		return
	fi
	if [ "$now" = "$version" ]; then
		say "$name $version is already installed, and there is nothing newer."
		return
	fi
	# Another program may have the same name.
	if [ -e "$program" ] && ! listed "$program"; then
		fail "there is already a $program that this script did not install. Move it away, or choose another folder with --to."
	fi

	base=$name-$version-$cpu-linux
	get "$version" SHA256SUMS
	get "$version" "$base.tar.gz"
	grep -E "^[0-9a-f]{64} [ *]$base\\.tar\\.gz\$" "$temp/SHA256SUMS" >"$temp/sum" ||
		fail "the release has no checksum for $base.tar.gz"
	(cd "$temp" && sha256sum -c sum >/dev/null 2>&1) ||
		fail "$base.tar.gz does not match its checksum. Nothing was installed; try again."
	tar -xzf "$temp/$base.tar.gz" -C "$temp" || fail "cannot unpack $base.tar.gz. Nothing was installed."
	"$temp/$base/$name" --version >/dev/null || fail "the new program does not run here. Nothing was changed."

	man=$share/man/man1/$name.1
	bash=$share/bash-completion/completions/$name
	fish=$share/fish/vendor_completions.d/$name.fish
	zsh=$share/zsh/site-functions/_$name
	(umask 077 && mkdir -p -- "$data")
	{
		[ -d "$from" ] || printf 'from %s\n' "$from"
		printf 'file %s\n' "$program" "$man" "$bash" "$fish" "$zsh"
	} >"$temp/receipt"
	# First of all, so that whatever happens from here on can be removed again.
	cp -- "$temp/receipt" "$receipt"
	put "$temp/$base/$name.1" "$man" 644
	put "$temp/$base/completions/$name.bash" "$bash" 644
	put "$temp/$base/completions/$name.fish" "$fish" 644
	put "$temp/$base/completions/_$name" "$zsh" 644
	put "$temp/$base/$name" "$program" 755

	if [ -n "$now" ]; then
		say "$name $now is now $version."
		return
	fi
	say "$name $version is in $to."
	case :$PATH: in
	*:"$to":*) ;;
	*)
		say
		say "Your shell does not look there yet. Add this to its start file, such as ~/.profile, and open a new terminal:"
		say "  export PATH=\"$to:\$PATH\""
		;;
	esac
	case ${SHELL:-} in
	*/zsh)
		say
		say "For completions in zsh, put this above compinit in ~/.zshrc:"
		say "  fpath=($share/zsh/site-functions \$fpath)"
		;;
	esac
	say
	say "Next: $name setup"
}

# All of it is read before any of it runs, so a download that breaks off does nothing.
main "$@"

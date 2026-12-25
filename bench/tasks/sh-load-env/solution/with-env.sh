#!/bin/bash
# Usage: with-env.sh FILE COMMAND [ARG...]

die() {
    printf 'with-env.sh: %s\n' "$1" >&2
    exit 2
}

[ $# -ge 2 ] || die "usage: with-env.sh FILE COMMAND [ARG...]"
file=$1
shift
[ -f "$file" ] && [ -r "$file" ] || die "cannot read $file"

trim() { # sets $text
    text=$1
    text=${text#"${text%%[![:space:]]*}"}
    text=${text%"${text##*[![:space:]]}"}
}

unescape() { # sets $text
    local rest=$1
    text=
    while [[ $rest == *\\* ]]; do
        text+=${rest%%\\*}
        rest=${rest#*\\}
        case $rest in
            n*) text+=$'\n' rest=${rest:1} ;;
            [\"\\\$]*) text+=${rest:0:1} rest=${rest:1} ;;
            *) text+=\\ ;;
        esac
    done
    text+=$rest
}

# Kept in a list for `env`, because setting them here could change this very script, as with PATH or IFS.
vars=()
number=0
single="^'([^']*)'([[:space:]]+#.*)?\$"
double='^"(([^"\\]|\\.)*)"([[:space:]]+#.*)?$'
while IFS= read -r line || [ -n "$line" ]; do
    number=$((number + 1))
    trim "$line"
    [[ -z $text || $text == \#* ]] && continue
    [[ $text =~ ^(export[[:space:]]+)?([A-Za-z_][A-Za-z0-9_]*)[[:space:]]*=(.*)$ ]] || die "$file, line $number: expected NAME=VALUE"
    name=${BASH_REMATCH[2]} raw=${BASH_REMATCH[3]}
    trim "$raw"
    case $text in
        \'*)
            [[ $text =~ $single ]] || die "$file, line $number: the value does not end with its quote"
            text=${BASH_REMATCH[1]}
            ;;
        \"*)
            [[ $text =~ $double ]] || die "$file, line $number: the value does not end with its quote"
            unescape "${BASH_REMATCH[1]}"
            ;;
        *)
            # From the untrimmed text, so that a comment right after the = counts too.
            text=${raw%%[[:space:]]#*}
            trim "$text"
            ;;
    esac
    vars+=("$name=$text")
done <"$file"

# An = in the name of the command would look like one more variable to env.
if [[ $1 == *=* ]]; then
    exec env -- "${vars[@]}" bash -c 'exec "$@"' bash "$@"
fi
exec env -- "${vars[@]}" "$@"

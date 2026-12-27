#!/usr/bin/env bash
# Checks that commit subjects follow Conventional Commits, as described in
# CONTRIBUTING.md, "Commits":
#
#   type(scope): what it does        for example: fix(output): count errors for each part
#
#   scripts/check-commits.sh <range>          every commit in a git range, such as origin/master..HEAD
#   scripts/check-commits.sh --file <path>    one message; the commit-msg hook (scripts/hooks) uses this
#
# Commits from before the format was adopted (ancestors of ADOPTED) are not
# checked. Exits 1 and names each subject that does not fit.
set -euo pipefail

TYPES="feat|fix|docs|test|refactor|perf|build|ci|chore|style|revert"
SCOPES="cli|setup|config|detect|output|android|doctor|completions|scripts|ci|deps|release"
MAX_LENGTH=72
# The last commit before Conventional Commits.
ADOPTED=e0f2ec1

scope="($SCOPES)"
pattern="^($TYPES)(\\($scope(, ?$scope)*\\))?!?: [^ ]"

# Prints why a subject does not fit, or nothing when it does.
problem() {
    local subject=$1
    case $subject in
        "Merge "* | "Revert \""* | "fixup! "* | "squash! "* | "amend! "*) return ;;
    esac
    if ! [[ $subject =~ $pattern ]]; then
        echo "not 'type(scope): summary'; types: ${TYPES//|/, }; scopes: ${SCOPES//|/, }"
    elif (( ${#subject} > MAX_LENGTH )); then
        echo "longer than $MAX_LENGTH characters (${#subject})"
    fi
}

failures=0
report() {
    local where=$1 subject=$2 why
    why=$(problem "$subject")
    [ -z "$why" ] && return
    echo "$where: \"$subject\": $why" >&2
    failures=$((failures + 1))
}

case ${1:-} in
    --file)
        [ -n "${2:-}" ] || { echo "usage: $0 --file <message file>" >&2; exit 2; }
        # The first line that is neither blank nor a comment is the subject.
        subject=$(grep -v -e '^#' -e '^[[:space:]]*$' "$2" | head -n 1 || true)
        # git itself stops a commit without a message, and says so better.
        [ -z "$subject" ] || report "commit message" "$subject"
        ;;
    "" | -h | --help)
        sed -n '2,11p' "$0" | sed 's/^# \{0,1\}//'
        exit 2
        ;;
    *)
        range=("$1")
        git cat-file -e "$ADOPTED^{commit}" 2>/dev/null && range+=("^$ADOPTED")
        # Not read straight from git log: a wrong range has to be an error.
        commits=$(git log --no-merges --format='%h%x09%s' "${range[@]}")
        while IFS=$'\t' read -r hash subject; do
            [ -z "$hash" ] || report "$hash" "$subject"
        done <<< "$commits"
        ;;
esac

if (( failures > 0 )); then
    echo "See CONTRIBUTING.md, \"Commits\". To reword the last commit: git commit --amend" >&2
    exit 1
fi

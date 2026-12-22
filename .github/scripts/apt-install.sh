#!/usr/bin/env bash
# Install system packages with apt. When Ubuntu's mirrors are slow or unreachable,
# retry on another mirror, then give up instead of hanging until the job's
# six-hour timeout.
#
# Usage: .github/scripts/apt-install.sh <package>...

set -euo pipefail

opts=(-o Acquire::Retries=3 -o Acquire::http::Timeout=30 -o Acquire::https::Timeout=30)

fail() {
	echo "::error title=Could not install system packages::$1 This is usually an Ubuntu mirror or DNS outage rather than a problem with this change. Check https://status.canonical.com and https://www.githubstatus.com, then re-run the job."
	exit 1
}

# Only download here, so that a timeout never interrupts dpkg. apt keeps what it has
# already fetched, so each retry continues from there.
download() {
	timeout "$1" sudo apt-get "${opts[@]}" update &&
		timeout "$1" sudo apt-get "${opts[@]}" install -y --download-only "${@:2}"
}

# This normally takes under a minute, so leave a slow mirror early.
if ! download 120 "$@"; then
	echo "::warning::Downloading system packages failed or took longer than 120s. Retrying without the Azure mirror."
	# GitHub's runners list Azure's mirror first, then Ubuntu's own.
	sudo sed -i '/azure/d' /etc/apt/apt-mirrors.txt || true
	download 300 "$@" || download 300 "$@" || fail "Downloading failed or timed out three times."
fi

timeout 300 sudo apt-get install -y --no-download "$@" || fail "apt-get install failed or took longer than 300s."

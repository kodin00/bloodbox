#!/usr/bin/env bash
# Restores the firewall rules if something has removed them, such as `nft flush ruleset`. Runs as root every 15 seconds.
#
# Without the rules, sandboxes could reach this machine, private networks and each other. So if the rules can't be
# restored, this stops all of them.
set -euo pipefail

has_rules() { nft list table inet bloodbox >/dev/null 2>&1; }

if has_rules; then exit 0; fi
echo "the firewall rules are gone, restoring them" >&2
systemctl reload bloodbox-network || true
if has_rules; then exit 0; fi
echo "the firewall rules can't be restored, stopping bloodbox" >&2
# bloodbox needs this service, so it stops too, and can't start again without the rules.
systemctl stop bloodbox-network
exit 1

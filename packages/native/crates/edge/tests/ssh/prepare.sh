#!/usr/bin/env bash
# Prepares a disposable machine for tests/ssh/openssh.rs: a user `tester` with a
# password and two keys, and two `sshd` on 127.0.0.1. .github/workflows/ssh-remotes.yml
# runs it; it changes the machine's users, so it runs nowhere else.
#   prepare.sh <directory for the password, the passphrase and the keys>
set -euo pipefail
[ "${GITHUB_ACTIONS:-}" = true ] && [ "${RUNNER_ENVIRONMENT:-}" = github-hosted ] || { echo 'only on a disposable runner' >&2; exit 1; }
given=$1
install -d -m 700 "$given" ~/.ssh
openssl rand -hex 16 > "$given/password"
openssl rand -hex 16 > "$given/passphrase"
ssh-keygen -q -t ed25519 -f "$given/key" -N "$(cat "$given/passphrase")"
# Without a passphrase: what connects again by itself.
ssh-keygen -q -t ed25519 -f "$given/plain" -N ''
if [ "$(uname)" = Darwin ]; then
  sudo sysadminctl -addUser tester -password "$(cat "$given/password")"
  sudo createhomedir -c -u tester > /dev/null
  # Where Remote Login is limited to a group, its rule holds for every sshd.
  sudo dseditgroup -o edit -a tester -t user com.apple.access_ssh 2> /dev/null || true
  home=/Users/tester group=staff
else
  sudo useradd --create-home --shell /bin/sh tester
  echo "tester:$(cat "$given/password")" | sudo chpasswd
  sudo mkdir -p /run/sshd
  home=/home/tester group=tester
fi
cat "$given/key.pub" "$given/plain.pub" > "$given/authorized_keys"
sudo install -d -m 700 -o tester -g "$group" "$home/.ssh"
sudo install -m 600 -o tester -g "$group" "$given/authorized_keys" "$home/.ssh/authorized_keys"
# The one who runs the tests logs in to their own account for the real `devryan`.
cat "$given/plain.pub" >> ~/.ssh/authorized_keys
chmod 600 ~/.ssh/authorized_keys
for port in 2222 2223; do
  sudo ssh-keygen -q -t ed25519 -f "/etc/ssh/test-$port" -N ''
  printf '%s\n' "Port $port" 'ListenAddress 127.0.0.1' "HostKey /etc/ssh/test-$port" "PidFile /var/run/sshd-test-$port.pid" \
    'UsePAM yes' 'PasswordAuthentication yes' 'KbdInteractiveAuthentication yes' "AllowUsers tester $(id -un)" \
    | sudo tee "/etc/ssh/test-$port.conf" > /dev/null
  sudo /usr/sbin/sshd -f "/etc/ssh/test-$port.conf"
done
# The test copies a line of known_hosts to the other port, so it must be readable.
printf 'HashKnownHosts no\n' > ~/.ssh/config
chmod 600 ~/.ssh/config
command -v ssh
ssh -V

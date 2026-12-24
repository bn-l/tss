#!/usr/bin/env bash
# Runs the tests of tss used over SSH (crates/tss/tests/tui/ssh.rs) over a
# real connection to this machine, as a user made for them, who has never
# logged in at its screen: on a Mac, what the Trash does then is one of the
# things tested.
#
# It adds a user to the machine and starts its SSH server, so it runs only on
# GitHub's runners, which are thrown away after each job. It takes no path:
# the only folders tss is run on are ones the tests make in that user's home.
set -euo pipefail

if [[ $# -gt 0 || ${GITHUB_ACTIONS:-} != true ]]; then
  echo "refusing to run: this adds a user to the machine, so only on GitHub's runners, and takes no path" >&2
  exit 2
fi

cd "$(dirname "$0")/.."
user=tssremote
key=$RUNNER_TEMP/tss-ssh-key
config=$RUNNER_TEMP/tss-ssh-config

ssh-keygen -q -t ed25519 -N '' -f "$key"
case $(uname) in
  Darwin)
    home=/Users/$user
    sudo sysadminctl -addUser "$user" -password "$(openssl rand -hex 16)"
    [[ -d $home ]] || sudo createhomedir -c -u "$user"
    # Only those in this group may log in, where there is one.
    if dseditgroup -o read com.apple.access_ssh >/dev/null 2>&1; then
      sudo dseditgroup -o edit -a "$user" -t user com.apple.access_ssh
    fi
    if ! nc -z localhost 22; then
      sudo launchctl enable system/com.openssh.sshd
      sudo launchctl bootstrap system /System/Library/LaunchDaemons/ssh.plist
    fi
    ;;
  Linux)
    home=/home/$user
    sudo useradd --create-home --shell /bin/bash "$user"
    # The runner's image gives every user its own user's folders.
    sudo sed -i '/^XDG_/d' /etc/environment
    command -v sshd >/dev/null || [[ -x /usr/sbin/sshd ]] || sudo apt-get install -y openssh-server
    sudo systemctl start ssh
    ;;
esac

sudo mkdir -p "$home/.ssh"
sudo cp "$key.pub" "$home/.ssh/authorized_keys"
sudo chown -R "$user" "$home/.ssh"
sudo chmod 700 "$home/.ssh"
sudo chmod 600 "$home/.ssh/authorized_keys"

cat >"$config" <<EOF
Host tss-remote
  HostName localhost
  User $user
  IdentityFile $key
  IdentitiesOnly yes
  BatchMode yes
  StrictHostKeyChecking accept-new
  UserKnownHostsFile $RUNNER_TEMP/tss-ssh-known-hosts
  LogLevel ERROR
EOF
ssh -F "$config" tss-remote 'echo "connected as $(whoami) on $(uname -s)"'

cargo build --locked -p tss
sudo install -d /usr/local/bin
sudo install -m 755 target/debug/tss /usr/local/bin/tss

TSS_TEST_SSH=$config cargo nextest run --locked --no-fail-fast -p tss --test tui \
  --run-ignored only -E 'test(ssh::)'

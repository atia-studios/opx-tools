#!/bin/sh
set -eu

if [ ! -r /run/secrets/opx_test_password ]; then
    echo "Missing Docker test password secret." >&2
    exit 1
fi

case "${OPX_TEST_PASSWORD_AUTH:-yes}" in
    yes|no) ;;
    *)
        echo "OPX_TEST_PASSWORD_AUTH must be yes or no." >&2
        exit 1
        ;;
esac
sed -i "s/^PasswordAuthentication yes$/PasswordAuthentication ${OPX_TEST_PASSWORD_AUTH:-yes}/" /etc/ssh/sshd_config

password=$(cat /run/secrets/opx_test_password)
if [ -z "$password" ]; then
    echo "Docker test password secret is empty." >&2
    exit 1
fi
printf 'opx-test:%s\n' "$password" | chpasswd
unset password

ssh-keygen -A
install -d -m 0755 /run/sshd
/usr/sbin/sshd -t -f /etc/ssh/sshd_config
exec /usr/sbin/sshd -D -e -f /etc/ssh/sshd_config

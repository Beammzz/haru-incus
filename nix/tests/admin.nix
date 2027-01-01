# For the VM tests: the hub's user as its owner makes it, and their codes.
pkgs:
let
  python = pkgs.python3.withPackages (ps: [
    ps.pexpect
    ps.websocket-client
  ]);
  # RFC 6238 code (SHA-1, 6 digits, 30 s) for a base32 secret, made in the
  # VM so the driver's clock doesn't matter.
  totp = ''
    import base64, hashlib, hmac, struct, time

    def totp(secret):
        key = base64.b32decode(secret + "=" * (-len(secret) % 8))
        msg = struct.pack(">Q", int(time.time()) // 30)
        mac = hmac.new(key, msg, hashlib.sha1).digest()
        off = mac[-1] & 15
        code = struct.unpack(">I", mac[off:off + 4])[0] & 0x7FFFFFFF
        return "%06d" % (code % 1000000)
  '';
  totpCode = pkgs.writeScriptBin "totp-code" ''
    #!${python}/bin/python3
    import sys
    ${totp}
    print(totp(open(sys.argv[1]).read().strip()))
  '';
  # `admin init` as the docs say, answering its prompts; saves the TOTP
  # secret to the file given.
  adminInit = pkgs.writeScriptBin "admin-init" ''
    #!${python}/bin/python3
    import sys, pexpect
    ${totp}
    user, password, out = sys.argv[1:4]
    p = pexpect.spawn(
        "sudo -u incus-ui incus-ui admin init --config /etc/incus-ui/config.toml",
        encoding="utf-8", timeout=60,
    )
    p.logfile_read = sys.stderr
    p.expect("Username: ")
    p.sendline(user)
    p.expect("Password .*: ")
    p.sendline(password)
    p.expect("Password again: ")
    p.sendline(password)
    p.expect(r"secret=([A-Z2-7]+)")
    secret = p.match.group(1)
    p.expect("Code from the app: ")
    p.sendline(totp(secret))
    p.expect("created")
    p.expect(pexpect.EOF)
    open(out, "w").write(secret)
  '';
in
{
  inherit python totpCode adminInit;
}

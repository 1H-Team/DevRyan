//! What a saved remote's SSH command may say, and the host names an import
//! offers (crates/edge/src/ssh/command.rs, hosts.rs).

use std::path::PathBuf;

use devryan_edge::ssh::command::parse;
use devryan_edge::ssh::hosts::import;
use serde_json::json;

fn parsed(command: &str) -> (String, Vec<String>) {
    let target = parse(command).unwrap_or_else(|error| panic!("{command}: {error}"));
    (target.destination, target.args)
}

fn refused(command: &str) -> String {
    match parse(command) {
        Ok(target) => panic!("{command} was taken as {target:?}"),
        Err(error) => error.code,
    }
}

#[test]
fn what_names_the_remote_is_taken() {
    assert_eq!(parsed("ssh box"), ("box".into(), vec![]));
    assert_eq!(parsed("  someone@box.example  "), ("someone@box.example".into(), vec![]));
    assert_eq!(parsed("ssh ssh://someone@[::1]:2222"), ("ssh://someone@[::1]:2222".into(), vec![]));
    assert_eq!(
        parsed("ssh -p 2222 -lsomeone -J me@jump:22,other -F /etc/a.conf -i '/Users/you/my keys/id' -4 -C box"),
        (
            "box".into(),
            [
                "-p",
                "2222",
                "-l",
                "someone",
                "-J",
                "me@jump:22,other",
                "-F",
                "/etc/a.conf",
                "-i",
                "/Users/you/my keys/id",
                "-4",
                "-C"
            ]
            .map(String::from)
            .to_vec()
        )
    );
    assert_eq!(
        parsed("ssh -o ServerAliveInterval=30 -oUser=me -o 'connecttimeout 5' -o IdentityFile=/k box"),
        (
            "box".into(),
            ["-o", "ServerAliveInterval=30", "-o", "User=me", "-o", "ConnectTimeout=5", "-i", "/k"]
                .map(String::from)
                .to_vec()
        )
    );
}

#[test]
fn a_key_or_config_path_must_be_the_full_path() {
    for command in [
        "ssh -i ~/.ssh/id_ed25519 box",
        "ssh -i~/.ssh/id box",
        "ssh -F ~/conf box",
        "ssh -o IdentityFile=~/.ssh/id box",
        "ssh -i id box",
        "ssh -i %d/.ssh/id box",
        "ssh -F none box",
    ] {
        assert_eq!(refused(command), "ssh_path_not_full", "{command}");
    }
    assert!(parse("ssh -i ~/.ssh/id_ed25519 box").unwrap_err().message.contains("full path"));
}

#[test]
fn everything_else_is_refused() {
    for option in [
        "ProxyCommand=nc %h %p",
        "proxycommand=x",
        "ProxyUseFdpass=yes",
        "LocalCommand=x",
        "PermitLocalCommand=yes",
        "KnownHostsCommand=x",
        "StrictHostKeyChecking=no",
        "UserKnownHostsFile=/dev/null",
        "GlobalKnownHostsFile=/dev/null",
        "HostKeyAlias=other",
        "VerifyHostKeyDNS=yes",
        "UpdateHostKeys=no",
        "NoHostAuthenticationForLocalhost=yes",
        "CheckHostIP=no",
        "ControlMaster=auto",
        "ControlPath=/x",
        "ControlPersist=yes",
        "BatchMode=yes",
        "ForwardAgent=yes",
        "ForwardX11=yes",
        "Include=/x",
        "Match=exec x",
        "PKCS11Provider=/x.so",
        "SecurityKeyProvider=/x.so",
        "XAuthLocation=/x",
        "RemoteCommand=x",
        "LocalForward=1 a:1",
        "RemoteForward=1 a:1",
        "DynamicForward=1",
        "Tunnel=yes",
        "SendEnv=*",
        "SetEnv=A=b",
        "IdentityAgent=/x",
        "CanonicalizeHostname=yes",
        "User=-x",
        "User=a b",
        "HostName=a;b",
        "HostName=-oX",
        "Port=",
        "ProxyJump=-oProxyCommand=x",
        "Port",
    ] {
        assert_eq!(refused(&format!("ssh -o '{option}' box")), "ssh_option_refused", "{option}");
    }
    for command in [
        "ssh -A box",
        "ssh -X box",
        "ssh -Y box",
        "ssh -M box",
        "ssh -S /x box",
        "ssh -L 1:a:1 box",
        "ssh -R 1:a:1 box",
        "ssh -D 1 box",
        "ssh -W a:1 box",
        "ssh -w 0 box",
        "ssh -E /x box",
        "ssh -I /x.so box",
        "ssh -t box",
        "ssh -vvv box",
        "ssh -4C box",
        "ssh -p 0 box",
        "ssh -p 70000 box",
        "ssh -p x box",
        "ssh -J 'a;b' box",
        "ssh -J -oX box",
        "ssh -l '$(x)' box",
        "ssh -- box",
        "ssh --help box",
    ] {
        assert_eq!(refused(command), "ssh_option_refused", "{command}");
    }
    for command in [
        "",
        "ssh",
        "ssh -4",
        "ssh -p",
        "ssh 'box",
        "ssh box uname",
        "ssh box -p 22",
        "ssh 'a b'",
        "ssh 'box;x'",
        "ssh '`x`'",
        "ssh '$(x)'",
        "ssh a@-box",
        "ssh 'ssh://-oX'",
        "ssh 'bo\nx'",
        "ssh ''",
    ] {
        assert_eq!(refused(command), "ssh_command_invalid", "{command:?}");
    }
    assert_eq!(refused(&format!("ssh {}", "a".repeat(5000))), "ssh_command_invalid");
    // An error repeats nothing but the option's name.
    let error = parse("ssh -o ProxyCommand=secret-value box").unwrap_err();
    assert!(error.message.contains("ProxyCommand") && !error.message.contains("secret-value"));
}

struct Home(PathBuf);
impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn an_import_offers_the_host_names_and_reads_nothing_else() {
    let home = Home(std::env::temp_dir().join(format!("dre-ssh-hosts-{}", std::process::id())));
    let ssh = home.0.join(".ssh");
    std::fs::create_dir_all(ssh.join("conf.d")).unwrap();
    std::fs::write(
        ssh.join("config"),
        "Host zeta alpha !not *\n  IdentityFile ~/.ssh/canary\n  HostName canary.example\nHost=\"quoted\"\nhost *.lan # canary\nHost bad;name -oX\n\
         Include conf.d/*.conf ~/.ssh/more missing\nInclude config\n",
    )
    .unwrap();
    std::fs::write(ssh.join("conf.d/a.conf"), "HOST beta alpha\n").unwrap();
    std::fs::write(ssh.join("conf.d/b.txt"), "Host unread\n").unwrap();
    std::fs::write(ssh.join("more"), "Host gamma\n").unwrap();
    let system = home.0.join("ssh_config");
    std::fs::write(&system, "Host delta alpha\n").unwrap();
    let hosts = import(&home.0, &system);
    let of = |host: &str, pattern: bool, source: &str| json!({ "host": host, "pattern": pattern, "source": source, "sshCommand": format!("ssh {host}") });
    assert_eq!(
        hosts,
        json!([
            of("*.lan", true, "user"),
            of("alpha", false, "user"),
            of("beta", false, "user"),
            of("delta", false, "global"),
            of("gamma", false, "user"),
            of("quoted", false, "user"),
            of("zeta", false, "user"),
        ])
    );
    assert!(!hosts.to_string().contains("canary"));
    assert_eq!(import(&home.0.join("nobody"), &home.0.join("none")), json!([]));
}

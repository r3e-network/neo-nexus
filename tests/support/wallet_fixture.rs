//! Match the permission requirements of the real local wallet reader.

pub fn protect_password(path: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    #[cfg(windows)]
    {
        // Elevated runners may create files owned by Administrators. Grant
        // only the actual owner SID, without inheriting the temp folder ACL.
        let result = std::process::Command::new("powershell.exe")
            .env("FIXTURE_PATH", path)
            .args(["-NoProfile", "-NonInteractive", "-Command"])
            .arg(
                r#"
                $ErrorActionPreference = 'Stop'
                $file = $env:FIXTURE_PATH
                $owner = [IO.File]::GetAccessControl($file).GetOwner([Security.Principal.SecurityIdentifier])
                $acl = [Security.AccessControl.FileSecurity]::new()
                $acl.SetAccessRuleProtection($true, $false)
                $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new($owner, 'FullControl', 'Allow'))
                [IO.File]::SetAccessControl($file, $acl)
                "#,
            )
            .output()
            .expect("set test wallet permissions");
        assert!(
            result.status.success(),
            "test password ACL: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
}

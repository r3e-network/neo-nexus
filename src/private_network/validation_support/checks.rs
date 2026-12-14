use super::super::*;

pub(in crate::private_network) fn collect_port(
    ports: &mut BTreeMap<u16, Vec<String>>,
    port: u16,
    label: String,
) {
    ports.entry(port).or_default().push(label);
}

pub(in crate::private_network) fn add_file_check(
    checks: &mut Vec<LaunchPackValidationCheck>,
    category: &str,
    label: impl Into<String>,
    path: &Path,
) {
    let (status, message) = match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => {
            (LaunchPackValidationStatus::Pass, path.display().to_string())
        }
        Ok(_) => (
            LaunchPackValidationStatus::Fail,
            format!("{} is not a regular file", path.display()),
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (
            LaunchPackValidationStatus::Fail,
            format!("{} does not exist", path.display()),
        ),
        Err(error) => (
            LaunchPackValidationStatus::Fail,
            format!("{} could not be inspected ({error})", path.display()),
        ),
    };
    add_check(checks, category, label, status, message);
}

pub(in crate::private_network) fn add_dir_check(
    checks: &mut Vec<LaunchPackValidationCheck>,
    category: &str,
    label: impl Into<String>,
    path: &Path,
) {
    let (status, message) = match fs::metadata(path) {
        Ok(metadata) if metadata.is_dir() => {
            (LaunchPackValidationStatus::Pass, path.display().to_string())
        }
        Ok(_) => (
            LaunchPackValidationStatus::Fail,
            format!("{} is not a directory", path.display()),
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (
            LaunchPackValidationStatus::Fail,
            format!("{} does not exist", path.display()),
        ),
        Err(error) => (
            LaunchPackValidationStatus::Fail,
            format!("{} could not be inspected ({error})", path.display()),
        ),
    };
    add_check(checks, category, label, status, message);
}

pub(in crate::private_network) fn add_check(
    checks: &mut Vec<LaunchPackValidationCheck>,
    category: &str,
    label: impl Into<String>,
    status: LaunchPackValidationStatus,
    message: String,
) {
    checks.push(LaunchPackValidationCheck {
        category: category.to_string(),
        label: label.into(),
        status,
        message,
    });
}

use std::path::Path;

use anyhow::Result;

use super::{
    discard, publish_file_set, publish_staged, publish_target_is_file, staged_path, StagedPath,
};

#[test]
fn a_set_is_published_whole_and_replaces_the_previous_one() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let output = dir.path();

    let first = publish_file_set(output, &[("report.txt", b"one"), ("report.json", b"{}")])?;
    assert_eq!(first[0], output.join("report.txt"));
    assert_eq!(first[1], output.join("report.json"));

    let second = publish_file_set(
        output,
        &[("report.txt", b"two"), ("report.json", b"{\"n\":2}")],
    )?;
    assert_eq!(std::fs::read(&second[0])?, b"two".to_vec());
    assert_eq!(std::fs::read_to_string(&second[1])?, "{\"n\":2}");
    assert!(leftovers(output)?.is_empty());
    Ok(())
}

#[test]
fn a_name_held_by_something_that_is_not_a_file_is_refused_before_anything_is_written() -> Result<()>
{
    let dir = tempfile::tempdir()?;
    let output = dir.path();
    std::fs::create_dir(output.join("report.json"))?;

    let error = publish_file_set(output, &[("report.txt", b"text"), ("report.json", b"{}")])
        .expect_err("a published name held by a directory must be refused");
    assert!(
        error.to_string().contains("not a regular file"),
        "the refusal says what it refused: {error}"
    );
    assert!(!output.join("report.txt").exists());
    assert!(leftovers(output)?.is_empty());
    Ok(())
}

#[test]
fn a_publish_that_fails_part_way_puts_the_previous_set_back() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let output = dir.path();
    std::fs::write(output.join("report.txt"), b"previous text")?;

    // The second file cannot take its name: its directory does not exist.
    let staged = [
        staged_path(output, "report.txt"),
        StagedPath {
            temp: output.join("second.tmp"),
            published: output.join("missing").join("report.json"),
        },
    ];
    std::fs::write(&staged[0].temp, b"new text")?;
    std::fs::write(&staged[1].temp, b"new json")?;

    let error = publish_staged(&staged).expect_err("a name that cannot be taken must fail");
    let chain = format!("{error:#}");
    assert!(
        chain.contains("failed to publish"),
        "the failure names the file it could not publish: {chain}"
    );
    assert!(
        chain.contains("nothing was published"),
        "the failure says what the rollback did: {chain}"
    );
    assert_eq!(
        std::fs::read(output.join("report.txt"))?,
        b"previous text".to_vec()
    );
    assert!(leftovers(output)?.is_empty());
    Ok(())
}

/// A symbolic link is not a regular file, so the check that refuses a
/// directory has to refuse one too.
///
/// The name was inspected through Path::exists and Path::is_file, which both
/// follow links: a link to a regular file passed, and publishing then renamed
/// the link aside and deleted it, so an operator who had pointed a published
/// name at a shared location found a regular file there and no link.
#[test]
fn a_name_held_by_a_symbolic_link_is_refused_before_anything_is_written() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let output = dir.path();
    std::fs::write(output.join("shared.json"), b"{}")?;
    let link = output.join("report.json");
    if link_symlink(&output.join("shared.json"), &link).is_err() {
        // Creating a link needs a privilege Windows does not grant by default.
        // The directory case above already pins the refusal itself.
        return Ok(());
    }

    let error = publish_file_set(output, &[("report.txt", b"text"), ("report.json", b"{}")])
        .expect_err("a published name held by a link must be refused");
    assert!(
        error.to_string().contains("not a regular file"),
        "the refusal says what it refused: {error}"
    );
    assert!(!output.join("report.txt").exists());
    assert!(
        std::fs::symlink_metadata(&link)?.file_type().is_symlink(),
        "the link must still be there"
    );
    assert_eq!(std::fs::read(output.join("shared.json"))?, b"{}".to_vec());
    assert!(leftovers(output)?.is_empty());
    Ok(())
}

/// A link whose target is gone is not an empty name: it has to be refused like
/// any other name that is not a regular file, rather than silently replaced by
/// a publish that a rollback could not undo.
#[test]
fn a_name_held_by_a_dangling_link_is_refused_before_anything_is_written() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let output = dir.path();
    let link = output.join("report.json");
    if link_symlink(&output.join("never-written.json"), &link).is_err() {
        return Ok(());
    }

    let error = publish_file_set(output, &[("report.txt", b"text"), ("report.json", b"{}")])
        .expect_err("a published name held by a dangling link must be refused");
    assert!(
        error.to_string().contains("not a regular file"),
        "the refusal says what it refused: {error}"
    );
    assert!(
        std::fs::symlink_metadata(&link)?.file_type().is_symlink(),
        "the link must still be there"
    );
    assert!(leftovers(output)?.is_empty());
    Ok(())
}

/// A link planted after the preflight check is still not a free name: the
/// publish step inspects each destination again before setting anything aside.
#[test]
fn a_staged_publish_refuses_a_name_held_by_a_link_planted_after_staging() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let output = dir.path();
    let file = staged_path(output, "report.json");
    std::fs::write(&file.temp, b"{}")?;
    if link_symlink(&output.join("never-written.json"), &file.published).is_err() {
        return Ok(());
    }

    let error = publish_staged(std::slice::from_ref(&file))
        .expect_err("a dangling link at a published name must be refused");
    let chain = format!("{error:#}");
    assert!(
        chain.contains("not a regular file"),
        "the refusal says what it refused: {chain}"
    );
    assert!(
        std::fs::symlink_metadata(&file.published)?
            .file_type()
            .is_symlink(),
        "the link must still be there"
    );
    assert!(leftovers(output)?.is_empty());
    Ok(())
}

#[test]
fn an_uninspectable_published_name_is_not_read_as_free() -> Result<()> {
    let free = publish_target_is_file(
        Path::new("out/report.json"),
        Err(std::io::Error::from(std::io::ErrorKind::NotFound)),
    )?;
    assert!(!free);

    let error = publish_target_is_file(
        Path::new("out/report.json"),
        Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "access denied",
        )),
    )
    .err()
    .map(|error| format!("{error:#}"))
    .unwrap_or_default();
    assert!(
        error.contains("failed to inspect"),
        "unexpected error: {error}"
    );
    assert!(error.contains("access denied"), "unexpected error: {error}");
    Ok(())
}

/// Cleanup removes the temporary name itself, including a dangling link that
/// `Path::exists()` answers false for.
#[test]
fn discard_removes_a_temporary_name_held_by_a_dangling_link() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let output = dir.path();
    let file = staged_path(output, "report.json");
    if link_symlink(&output.join("never-written.json"), &file.temp).is_err() {
        return Ok(());
    }

    discard(std::slice::from_ref(&file));
    assert!(
        std::fs::symlink_metadata(&file.temp).is_err(),
        "a link waiting under the temporary name must be removed"
    );
    Ok(())
}

#[cfg(unix)]
fn link_symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn link_symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_file(target, link)
}

fn leftovers(dir: &Path) -> Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if name.ends_with(".tmp") || name.ends_with(".previous") {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

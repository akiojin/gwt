//! Contract tests for the release preparation workflow (Issue #3428).
//!
//! `Prepare Release` is the only supported release entrypoint, and every run
//! writes to a protected branch (`develop`) and opens a frozen snapshot's main
//! Release PR. Both actions need credentials the default `GITHUB_TOKEN` does
//! not have, so the token wiring is a contract — not an implementation
//! detail — and is pinned here.

use std::fs;
use std::path::PathBuf;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|path| path.parent())
        .expect("gwt crate must be nested under crates/")
        .to_path_buf()
}

fn prepare_release_workflow() -> String {
    let path = repo_root().join(".github/workflows/prepare-release.yml");
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

/// The bump commit lands on `develop`, which requires a pull request and 9
/// status checks. `GITHUB_TOKEN` cannot bypass that, so the push is rejected
/// with `GH006: Protected branch update failed` after the whole bump has
/// already been computed.
#[test]
fn prepare_release_pushes_to_protected_develop_with_bypass_credentials() {
    let workflow = prepare_release_workflow();

    assert!(
        !workflow.contains("token: ${{ secrets.GITHUB_TOKEN }}"),
        "the develop checkout must not carry GITHUB_TOKEN push credentials; \
         pushing the bump commit to protected develop needs the bypass PAT"
    );
    assert!(
        workflow.contains("token: ${{ secrets.PERSONAL_ACCESS_TOKEN }}"),
        "the develop checkout must use PERSONAL_ACCESS_TOKEN so the bump push \
         is not rejected by branch protection"
    );
}

/// A pull request opened with `GITHUB_TOKEN` does not start workflow runs, so
/// its 9 required checks stay pending forever and the Release PR can never
/// merge. The PR must be opened with the same PAT.
#[test]
fn release_pull_request_is_opened_with_credentials_that_start_required_checks() {
    let workflow = prepare_release_workflow();
    let pr_step = workflow
        .split("- name: Create or update Release PR")
        .nth(1)
        .expect("workflow must keep the Release PR step");

    assert!(
        pr_step.contains("GH_TOKEN: ${{ secrets.PERSONAL_ACCESS_TOKEN }}"),
        "the Release PR must be opened with PERSONAL_ACCESS_TOKEN; a PR opened \
         by GITHUB_TOKEN never triggers its own required checks"
    );
}

/// `scripts/release_issue_refs.py` classifies every ref through `gh`, which
/// refuses to run inside Actions without a token. Since Issue #3545 the same script also renders the
/// reference-only Release PR body (`--format pr-body`).
#[test]
fn release_pr_body_rendering_runs_gh_with_a_token() {
    let workflow = prepare_release_workflow();
    let step = workflow
        .split("- name: Render Release PR body")
        .nth(1)
        .and_then(|rest| rest.split("- name: ").next())
        .expect("workflow must keep the Release PR body step");

    assert!(
        step.contains("GH_TOKEN:"),
        "rendering the Release PR body shells out to `gh`, which needs a token \
         in Actions: {step}"
    );
    assert!(
        step.contains("--format pr-body"),
        "the Release PR body must come from release_issue_refs.py --format \
         pr-body so it stays reference-only (Issue #3545): {step}"
    );
}

/// The bump is expensive (toolchain install, `cargo set-version`, `cargo
/// update`, git-cliff). Discovering a missing secret only at push time throws
/// that work away and leaves an orphan local commit, so the run must refuse
/// before mutating anything.
#[test]
fn prepare_release_fails_fast_when_the_bypass_secret_is_missing() {
    let workflow = prepare_release_workflow();
    let preflight = workflow
        .split("- name: Apply version bump")
        .next()
        .expect("workflow must define steps before the version bump");

    assert!(
        preflight.contains("PERSONAL_ACCESS_TOKEN is not configured"),
        "the workflow must fail with an actionable message before the version \
         bump when the release PAT is missing"
    );
}

#[test]
fn release_pr_freezes_the_pushed_develop_version() {
    let workflow = prepare_release_workflow();
    let preflight = workflow.split("- name: Apply version bump").next().unwrap();
    assert!(
        preflight.contains("git ls-remote --heads origin \"refs/heads/release/${TAG_NAME}\""),
        "refuse an existing snapshot before changing version files or develop"
    );
    let snapshot = workflow
        .split("- name: Freeze release snapshot")
        .nth(1)
        .expect("freeze a versioned release head together with the develop bump");
    assert!(
        snapshot.contains("git push --atomic ")
            && snapshot.contains("HEAD:refs/heads/develop \"HEAD:refs/heads/${RELEASE_BRANCH}\""),
        "the bump and its snapshot land in one push, or a failure between them \
         leaves a version that no re-run can release"
    );
    assert!(!workflow.contains("git push origin develop"));
    assert!(snapshot.contains("RELEASE_BRANCH=\"release/${TAG_NAME}\""));
    assert!(
        snapshot.contains("--force-with-lease=\"refs/heads/${RELEASE_BRANCH}:\""),
        "create the release ref only when absent; never move a frozen head"
    );
    let pr_step = snapshot
        .split("- name: Create or update Release PR")
        .nth(1)
        .unwrap();
    assert!(pr_step.contains("--head \"$RELEASE_BRANCH\""));
    assert!(!pr_step.contains("--head develop"));
}

/// Merging the Release PR publishes a formal release, and auto-merge.yml arms
/// every Ready PR of the owner. The PR opens as a draft and no step marks it
/// Ready, so the owner's own action is what releases.
#[test]
fn release_pull_request_waits_for_the_owner_as_a_draft() {
    let workflow = prepare_release_workflow();
    let (_, pr_step) = workflow
        .split_once("- name: Create or update Release PR")
        .unwrap();
    assert!(pr_step.contains("gh pr create --draft --base main"));
    assert!(!workflow.contains("gh pr ready"));
    let auto_merge =
        fs::read_to_string(repo_root().join(".github/workflows/auto-merge.yml")).unwrap();
    assert!(auto_merge.contains("github.event.pull_request.draft == false &&"));
}

#[test]
fn release_branch_merges_trigger_release_without_reverse_sync() {
    let workflow = fs::read_to_string(repo_root().join(".github/workflows/release.yml")).unwrap();
    assert!(workflow.contains("from akiojin/release/"));
    assert!(!workflow.contains("sync-develop"));
}

fn release_workflow() -> String {
    fs::read_to_string(repo_root().join(".github/workflows/release.yml")).unwrap()
}

/// Issue #8213 AC-1: a develop push publishes a release candidate. The
/// candidate is a prerelease, so GitHub never reports it as the latest
/// release, and its version comes from `scripts/release_candidate.py`.
#[test]
fn develop_pushes_publish_a_prerelease_candidate() {
    let workflow = release_workflow();
    assert!(workflow.contains("branches: [main, develop]"));
    assert!(workflow.contains("github.ref == 'refs/heads/develop'"));
    assert!(workflow.contains("python3 scripts/release_candidate.py next"));
    let create = workflow
        .split("- name: Publish GitHub Release")
        .nth(1)
        .and_then(|rest| rest.split("- name: ").next())
        .expect("workflow must keep the release creation step");
    assert!(
        create.contains("--prerelease"),
        "a candidate must be created as a prerelease: {create}"
    );
}

/// A tagging run that hangs must not hold up the pushes behind it, and one that
/// is cut off must leave nothing half done: the tag comes last, and nothing that
/// runs before it writes to the repository's refs.
#[test]
fn tagging_is_cut_off_before_it_blocks_later_pushes() {
    let workflow: serde_yaml::Value = serde_yaml::from_str(&release_workflow()).unwrap();
    let job = &workflow["jobs"]["create-tag"];
    assert_eq!(job["timeout-minutes"].as_u64(), Some(15));
    let pushes: Vec<bool> = job["steps"]
        .as_sequence()
        .unwrap()
        .iter()
        .map(|step| {
            step["run"]
                .as_str()
                .is_some_and(|run| run.contains("git push"))
        })
        .collect();
    assert_eq!(pushes.iter().filter(|push| **push).count(), 1);
    assert_eq!(pushes.last(), Some(&true), "the tag is pushed last");
}

/// A candidate gives up on Apple's answer, so that the pushes behind it go on.
/// The keychain is put away also then, and an official release waits as before.
#[test]
fn notarizing_a_candidate_is_cut_off_before_it_blocks_later_pushes() {
    let workflow: serde_yaml::Value = serde_yaml::from_str(&release_workflow()).unwrap();
    let steps = workflow["jobs"]["build-dmg"]["steps"]
        .as_sequence()
        .unwrap();
    let step = |name: &str| steps.iter().find(|step| step["name"] == name).unwrap();
    assert_eq!(
        step("Sign and notarize DMG")["timeout-minutes"].as_str(),
        Some("${{ needs.create-tag.outputs.prerelease == 'true' && 30 || 360 }}")
    );
    assert_eq!(
        step("Cleanup macOS signing keychain")["if"].as_str(),
        Some("always()")
    );
}

/// Issue #8213: v9.187.0-rc.4 and rc.9 were left as drafts with no assets.
/// Both runs created the draft in `create-tag` and then lost a build job, so
/// `upload-release` was skipped and nothing removed the draft. A draft created
/// before the asset upload is also left behind when a run is cancelled between
/// the two (the workflow cancels superseded runs). The release is therefore
/// created in one final step, with every asset already downloaded, after every
/// build job has succeeded.
#[test]
fn the_release_is_created_only_after_every_build_succeeded() {
    let workflow = release_workflow();
    let create_tag = workflow
        .split("\n  create-tag:\n")
        .nth(1)
        .and_then(|rest| rest.split("\n  build-gwt:").next())
        .expect("release.yml must keep the create-tag job");
    assert!(
        !create_tag.contains("gh release create"),
        "create-tag runs before the builds and must not create the release"
    );

    let upload = workflow
        .split("\n  upload-release:\n")
        .nth(1)
        .expect("release.yml must keep the upload-release job");
    assert!(upload.contains("needs: [create-tag, build-gwt, build-msi, build-dmg, "));
    let download = upload
        .find("uses: actions/download-artifact@")
        .expect("upload-release must download every asset first");
    let publish = upload
        .split("- name: Publish GitHub Release")
        .nth(1)
        .and_then(|rest| rest.split("- name: ").next())
        .expect("upload-release must publish the release in one final step");
    assert!(download < upload.find("- name: Publish GitHub Release").unwrap());
    assert!(
        publish.contains("gh release create \"$TAG_NAME\" \"${ASSETS[@]}\""),
        "the release must be created together with its assets: {publish}"
    );
    assert!(
        !upload.contains("--draft\n") && !upload.contains("--draft \\"),
        "the release must never be created as a draft that a cancelled run leaves behind"
    );
    assert!(
        !upload.contains("softprops/action-gh-release"),
        "assets are uploaded by the publish step, not a separate step after creation"
    );
    assert!(
        publish.contains("--clobber") && publish.contains("--draft=false"),
        "a re-run must fill and publish a draft an older run left"
    );
}

/// Issue #9158 / #9159: the lists are made before anything is published, so a
/// failure stops the release, and they do not hide a missing build.
#[test]
fn a_release_lists_its_specs_and_its_shipped_parts() {
    let workflow = release_workflow();
    let upload = workflow.split("\n  upload-release:\n").nth(1).unwrap();
    let order = [
        "actions/download-artifact@",
        "node scripts/release_spec_evidence.mjs --tag \"$TAG_NAME\"",
        "node scripts/release_sbom.mjs --version \"$VERSION\"",
        "- name: Publish GitHub Release",
        "No release assets were downloaded",
        "ASSETS+=(lists/gwt-spec-evidence.json lists/gwt-sbom.cdx.json)",
        "cat spec-notes.txt",
        "--tail spec-notes.txt",
        "gh release create",
    ]
    .map(|part| {
        upload
            .find(part)
            .unwrap_or_else(|| panic!("missing: {part}"))
    });
    assert!(order.is_sorted(), "out of order: {order:?}");
}

/// v9.187.0 would have had a text of 266 KB. As one argument the system refuses
/// it, and GitHub refuses it too, both only after everything was built.
#[test]
fn a_long_changelog_does_not_stop_the_release_at_its_last_step() {
    let workflow = release_workflow();
    let publish = workflow
        .split("- name: Publish GitHub Release")
        .nth(1)
        .and_then(|rest| rest.split("- name: ").next())
        .unwrap();
    assert!(publish.contains("--notes-file release-notes.md"));
    assert!(
        !publish.contains("--notes \""),
        "the text must not be an argument"
    );
    let written = publish.find("python3 scripts/release_notes.py").unwrap();
    assert!(written < publish.find("gh release create").unwrap());
}

/// The built files are run once before they ship, and must report the version
/// they were stamped with.
#[test]
fn the_built_binaries_report_the_release_version() {
    let workflow = release_workflow();
    let build = release_job(&workflow, "build-gwt");
    let compiled = build.find("cargo build --release").unwrap();
    let checked = build
        .find("- name: Check the version the binaries report")
        .expect("build-gwt must run the binaries it built");
    let packed = build.find("- name: Prepare artifact").unwrap();
    assert!(compiled < checked && checked < packed);
}

/// release-flow FR-I04-1: every build keeps its symbols, apart from what users
/// download. They are taken out before the binaries are run, signed and packed,
/// and the artifact stays outside the `gwt-*` names the release publishes.
#[test]
fn every_release_keeps_its_symbols_apart_from_what_ships() {
    let workflow = release_workflow();
    let build = release_job(&workflow, "build-gwt");
    let order = [
        "CARGO_PROFILE_RELEASE_STRIP: none",
        "cargo build --release",
        "python3 scripts/release_symbols.py",
        "name: symbols-${{ matrix.platform }}",
        "retention-days: ${{ needs.create-tag.outputs.prerelease == 'true' && 14 || 90 }}",
        "- name: Check the version the binaries report",
        "- name: Sign macOS portable binaries",
        "- name: Prepare artifact (Windows)",
    ]
    .map(|part| {
        build
            .find(part)
            .unwrap_or_else(|| panic!("missing: {part}"))
    });
    assert!(order.is_sorted(), "out of order: {order:?}");
    let upload = workflow.split("\n  upload-release:\n").nth(1).unwrap();
    assert!(upload.contains("pattern: gwt-*\n") && !upload.contains("symbols"));
}

/// What ships is built as the candidate that was tried (release-flow FR-RC5).
/// The formal release once had settings of its own, and its Windows build ran
/// out of memory (v9.187.0), which no candidate could show.
#[test]
fn a_candidate_and_the_formal_release_are_built_with_the_same_settings() {
    let workflow = release_workflow();
    let build = release_job(&workflow, "build-gwt");
    let profile: Vec<_> = build
        .lines()
        .map(str::trim)
        .filter(|line| line.contains("CARGO_PROFILE_") || line.contains("cargo build"))
        .collect();
    assert_eq!(
        profile,
        [
            "CARGO_PROFILE_RELEASE_STRIP: none",
            "CARGO_PROFILE_RELEASE_DEBUG: ${{ runner.os == 'Windows' && 'line-tables-only' || 'none' }}",
            "run: cargo build --release -p gwt --target ${{ matrix.target }} --bin gwt --bin gwtd",
        ]
    );
    let manifest = std::fs::read_to_string(repo_root().join("Cargo.toml")).unwrap();
    let profile = manifest.split("\n[profile.release]\n").nth(1).unwrap();
    let profile = profile.split("\n[").next().unwrap();
    assert!(profile.contains("\nlto = \"thin\"\n") && profile.contains("\ncodegen-units = 16\n"));
}

/// The candidate is built from develop, whose Cargo.toml carries the last
/// formal version. Every build job must stamp the candidate version, or the
/// binary reports the old version and never sees the next candidate as newer.
/// A push that publishes no candidate must not build at all.
#[test]
fn every_build_job_builds_the_candidate_version_or_skips() {
    let workflow = release_workflow();
    // Skipped with build-gwt, which it asks for by name.
    assert!(release_job(&workflow, "build-dmg").contains("needs.build-gwt.result == 'success' &&"));
    for job in ["build-gwt", "build-msi"] {
        let body = release_job(&workflow, job);
        assert!(
            body.contains("if: needs.create-tag.outputs.tag_name != ''"),
            "{job} must skip when the push publishes no candidate"
        );
        if job != "build-gwt" {
            // Packages the binaries build-gwt stamped; pinned below.
            continue;
        }
        let stamp = body
            .find("- name: Apply release candidate version")
            .unwrap_or_else(|| panic!("{job} must stamp the candidate version"));
        let build = body
            .find("cargo build --release")
            .unwrap_or_else(|| panic!("{job} must build the release binaries"));
        assert!(
            stamp < build,
            "{job} must stamp the version before building"
        );
    }
}

fn release_job<'a>(workflow: &'a str, job: &str) -> &'a str {
    let body = workflow
        .split(&format!("\n  {job}:\n"))
        .nth(1)
        .and_then(|rest| rest.split("\n  upload-release:").next())
        .unwrap_or_else(|| panic!("release.yml must keep the {job} job"));
    body.split("\n  build-").next().unwrap()
}

/// Issue #5170: the DMG job used to repeat build-gwt's release build for the
/// same target (45 to 68 minutes of a macOS runner each, four macOS jobs per
/// candidate), which kept the macOS runners saturated and pull request checks
/// waiting. It packages the binaries build-gwt already built and stamped
/// instead of compiling them a second time.
#[test]
fn the_dmg_job_packages_the_binaries_build_gwt_built() {
    let workflow = release_workflow();
    let dmg = release_job(&workflow, "build-dmg");
    let gwt = release_job(&workflow, "build-gwt");

    assert!(
        dmg.contains("needs: [create-tag, build-gwt, "),
        "build-dmg must wait for the binaries build-gwt uploads"
    );
    assert!(
        !dmg.contains("cargo build"),
        "build-dmg must not compile the binaries a second time"
    );
    assert!(
        dmg.contains("uses: actions/download-artifact@")
            && dmg.contains("name: ${{ matrix.archive_name }}"),
        "build-dmg must take the binaries from build-gwt's artifact"
    );
    let archives: Vec<&str> = dmg
        .lines()
        .filter_map(|line| line.trim().strip_prefix("archive_name: "))
        .collect();
    assert_eq!(archives.len(), 2, "one archive per DMG architecture");
    for archive in archives {
        assert!(
            archive.starts_with("gwt-macos-")
                && gwt.contains(&format!("archive_name: {archive}\n")),
            "build-gwt must upload {archive} for the DMG job"
        );
    }
}

/// v9.187.0-rc.470 had failed its Windows tests, and still waited five hours
/// for Apple while every later candidate stood behind it.
#[test]
fn a_failed_candidate_is_not_sent_to_apple() {
    let workflow = release_workflow();
    let dmg = release_job(&workflow, "build-dmg");
    assert!(dmg.contains("needs: [create-tag, build-gwt, verify-build, verify-test, verify-lint]"));
    let upload = workflow.split("\n  upload-release:\n").nth(1).unwrap();
    // The very checks without which upload-release publishes nothing. A formal
    // release has none of them here, and goes on.
    let checks = "(needs.create-tag.outputs.prerelease != 'true' ||
      (needs.verify-build.result == 'success' && needs.verify-test.result == 'success' &&
      needs.verify-lint.result == 'success')) }}";
    assert!(dmg.contains(checks) && upload.contains(checks));
    assert!(dmg.contains("${{ !cancelled() &&"));
}

/// The MSI carries the same files as the portable Windows archive.
#[test]
fn the_msi_job_packages_the_binaries_build_gwt_built() {
    let workflow = release_workflow();
    let msi = release_job(&workflow, "build-msi");
    assert!(msi.contains("needs: [create-tag, build-gwt]"));
    assert!(
        !msi.contains("cargo build"),
        "build-msi must not compile the binaries a second time"
    );
    assert!(msi.contains("name: gwt-windows-x86_64.zip\n"));
    assert!(release_job(&workflow, "build-gwt").contains("archive_name: gwt-windows-x86_64.zip\n"));
    assert!(msi.contains("-DestinationPath bin\n") && msi.contains("-bindpath gwt=bin\n"));
}

/// A candidate closes no report and is not a formal release: the merge guard
/// and the feedback notification stay on the formal path.
#[test]
fn candidate_runs_skip_the_formal_release_side_effects() {
    let workflow = release_workflow();
    assert!(workflow.contains("if: github.event_name == 'push' && github.ref == 'refs/heads/main'"));
    assert!(workflow.contains(
        "if: github.repository == 'akiojin/gwt' && needs.create-tag.outputs.prerelease != 'true'"
    ));
}

/// Issue #8213 AC-2: a formal release is the promotion of a candidate. The
/// check runs before any version file changes, and again after the rebase
/// that can pull in merges the candidate does not cover.
#[test]
fn prepare_release_promotes_a_published_candidate_that_covers_develop() {
    let workflow = prepare_release_workflow();
    let guard = workflow
        .find("- name: Require a release candidate that covers develop")
        .expect("Prepare Release must require a release candidate");
    assert!(guard < workflow.find("- name: Apply version bump").unwrap());
    assert!(workflow.contains("release_candidate.py promotable --version \"$NEW_VERSION\")"));
    let push = workflow
        .split("git pull --rebase origin develop")
        .nth(1)
        .and_then(|rest| rest.split("git push --atomic").next())
        .expect("the bump is rebased before it is pushed");
    assert!(
        push.contains("release_candidate.py promotable --version \"$NEW_VERSION\" --ref HEAD~1"),
        "the rebased bump must still sit on source the candidate covers"
    );
    assert!(
        workflow.contains("grep -E '^v[0-9]+\\.[0-9]+\\.[0-9]+$'"),
        "the previous tag must be a formal tag, never a candidate tag"
    );
}

/// The candidate rule reads the published releases through `gh`, which refuses
/// to run inside Actions without a token. The second of the two steps that ask
/// had none, so no formal release could be prepared.
#[test]
fn every_step_that_asks_the_candidate_rule_has_a_token() {
    let workflow = prepare_release_workflow();
    let steps: Vec<_> = workflow
        .split("\n      - name: ")
        .filter(|step| step.contains("python3 scripts/release_candidate.py"))
        .collect();
    assert_eq!(steps.len(), 2);
    for step in steps {
        assert!(
            step.contains("\n          GH_TOKEN: ${{ secrets.GITHUB_TOKEN }}\n"),
            "{step}"
        );
    }
}

/// Every signature of the release goes through the one script, which never
/// signs without Apple's time stamp. The checks after it stay.
#[test]
fn every_macos_signature_is_made_by_the_script() {
    let workflow = release_workflow();
    assert_eq!(workflow.matches("scripts/macos-sign.sh ").count(), 6);
    assert!(!workflow.contains("codesign --force"));
    assert!(!workflow.contains("--sign "));
    assert_eq!(workflow.matches("codesign --verify ").count(), 5);
}

#[cfg(unix)]
mod sign {
    use super::*;
    use gwt_core::process::{resolved_command, ProcessPlanRequest};
    use std::os::unix::fs::PermissionsExt;

    const NO_TIME: &str = "gwt: A timestamp was expected but was not found.";

    /// Runs the script with a stand-in codesign: each answer is what one
    /// signing prints, and it fails unless the answer is "ok". Returns whether
    /// the script succeeded, how often it signed, and with what.
    fn sign(answers: &[&str], shown: &str) -> (bool, usize, String) {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        for (number, answer) in answers.iter().enumerate() {
            fs::write(at(&format!("answer-{}", number + 1)), answer).unwrap();
        }
        fs::write(at("shown"), shown).unwrap();
        fs::write(
            at("codesign"),
            r#"#!/usr/bin/env bash
here="$(dirname "$0")"
if [[ "$1" == --display ]]; then cat "$here/shown" >&2; exit 0; fi
echo "$*" >> "$here/signed"
answer="$here/answer-$(($(wc -l < "$here/signed")))"
[[ "$(cat "$answer")" == ok ]] && exit 0
echo "gwt: replacing existing signature" >&2
cat "$answer" >&2
exit 3
"#,
        )
        .unwrap();
        fs::set_permissions(at("codesign"), fs::Permissions::from_mode(0o755)).unwrap();
        let script = repo_root().join("scripts/macos-sign.sh");
        let output = resolved_command(ProcessPlanRequest::new("bash").args([
            script.to_str().unwrap(),
            "--options",
            "runtime",
            "gwt",
        ]))
        .unwrap()
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", dir.path().to_str().unwrap()),
        )
        .env("GWT_CODESIGN_IDENTITY", "the-identity")
        .env("GWT_SIGN_RETRY_SECONDS", "0")
        .output()
        .unwrap();
        let signed = fs::read_to_string(at("signed")).unwrap_or_default();
        (output.status.success(), signed.lines().count(), signed)
    }

    #[test]
    fn a_missing_time_stamp_is_asked_for_again_three_times_in_all() {
        let stamped = "Timestamp=Dec 29, 2026 at 16:25:36";
        let (signed, times, how) = sign(&[NO_TIME, NO_TIME, "ok"], stamped);
        assert!(signed);
        assert_eq!(times, 3);
        for line in how.lines() {
            assert_eq!(
                line,
                "--force --timestamp --sign the-identity --options runtime gwt"
            );
        }
        assert_eq!(sign(&["ok"], stamped).1, 1);
        let (signed, times, _) = sign(&[NO_TIME, NO_TIME, NO_TIME, "ok"], stamped);
        assert!(!signed);
        assert_eq!(times, 3);
    }

    #[test]
    fn any_other_failure_stops_at_once() {
        for refusal in [
            "error: The specified item could not be found in the keychain.",
            "gwt: errSecInternalComponent",
            "gwt: A timestamp was expected but was not found.\ngwt: errSecInternalComponent",
        ] {
            let (signed, times, _) = sign(&[refusal, "ok"], "Timestamp=now");
            assert!(!signed, "{refusal}");
            assert_eq!(times, 1, "{refusal}");
        }
    }

    #[test]
    fn a_signature_without_the_time_stamp_is_refused() {
        let (signed, times, _) = sign(&["ok", "ok"], "Signed Time=Dec 29, 2026 at 16:25:36");
        assert!(!signed);
        assert_eq!(times, 1);
    }
}

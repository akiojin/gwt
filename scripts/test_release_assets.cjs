const assert = require("node:assert/strict");
const fs = require("fs");
const os = require("os");
const path = require("path");
const { execFileSync, spawnSync } = require("child_process");

const {
  binaryNameForPlatform,
  bundleBinaryNamesForPlatform,
  daemonBinaryNameForPlatform,
  installBundleFromArchive,
  primaryReleaseAssetName,
  releaseAssetName,
} = require("./release-assets.cjs");

let failed = false;

function run(name, fn) {
  try {
    fn();
    console.log(`ok - ${name}`);
  } catch (error) {
    failed = true;
    console.error(`not ok - ${name}`);
    console.error(error && error.stack ? error.stack : error);
  }
}

run("release asset names match the public portable contract", () => {
  assert.equal(releaseAssetName("darwin", "arm64"), "gwt-macos-arm64.tar.gz");
  assert.equal(releaseAssetName("darwin", "x64"), "gwt-macos-x86_64.tar.gz");
  assert.equal(releaseAssetName("linux", "arm64"), "gwt-linux-aarch64.tar.gz");
  assert.equal(releaseAssetName("linux", "x64"), "gwt-linux-x86_64.tar.gz");
  assert.equal(releaseAssetName("win32", "x64"), "gwt-windows-x86_64.zip");
});

run("primary release asset names match the GUI-first install contract", () => {
  assert.equal(primaryReleaseAssetName("darwin", "arm64"), "gwt-macos-arm64.dmg");
  assert.equal(primaryReleaseAssetName("darwin", "x64"), "gwt-macos-x86_64.dmg");
  assert.equal(primaryReleaseAssetName("linux", "arm64"), "gwt-linux-aarch64.tar.gz");
  assert.equal(primaryReleaseAssetName("linux", "x64"), "gwt-linux-x86_64.tar.gz");
  assert.equal(primaryReleaseAssetName("win32", "x64"), "gwt-windows-x86_64.msi");
});

run("release helper keeps platform binary names stable", () => {
  assert.equal(binaryNameForPlatform("win32"), "gwt.exe");
  assert.equal(binaryNameForPlatform("linux"), "gwt");
  assert.equal(binaryNameForPlatform("darwin"), "gwt");
  assert.equal(daemonBinaryNameForPlatform("win32"), "gwtd.exe");
  assert.equal(daemonBinaryNameForPlatform("linux"), "gwtd");
  assert.equal(daemonBinaryNameForPlatform("darwin"), "gwtd");
});

run("release helper keeps bundle binary names stable", () => {
  assert.deepEqual(bundleBinaryNamesForPlatform("win32"), ["gwt.exe", "gwtd.exe"]);
  assert.deepEqual(bundleBinaryNamesForPlatform("linux"), ["gwt", "gwtd"]);
  assert.deepEqual(bundleBinaryNamesForPlatform("darwin"), ["gwt", "gwtd"]);
});

run("windows installer definition includes the gwtd companion binary", () => {
  const wix = fs.readFileSync(path.join(__dirname, "..", "wix", "main.wxs"), "utf8");
  assert.match(wix, /gwtd\.exe/);
});

// Each rule names one promise of the installer and the text that keeps it.
// The second half of every test takes the text away and expects the rule to
// notice, so a rule that matches anything cannot stay green.
function missingRules(rules, text) {
  return rules.filter(([, pattern]) => !pattern.test(text)).map(([name]) => name);
}

function assertRulesNotice(rules, text) {
  assert.deepEqual(missingRules(rules, text), []);
  for (const [name, pattern] of rules) {
    assert.ok(
      missingRules(rules, text.replace(pattern, "")).includes(name),
      `"${name}" must fail once its text is gone`
    );
  }
}

run("windows MSI keeps its install contract", () => {
  // SPEC release/installer-and-update AC-010, AC-011, AC-067, AC-068, AC-073.
  const wix = fs.readFileSync(path.join(__dirname, "..", "wix", "main.wxs"), "utf8");
  assertRulesNotice(
    [
      ["installs for one user", /<Package\b[^>]*\bScope="perUser"/],
      [
        "installs into %LOCALAPPDATA%\\Programs\\GWT",
        /<StandardDirectory Id="LocalAppDataFolder">\s*<Directory Id="GwtProgramsFolder" Name="Programs">\s*<Directory Id="INSTALLFOLDER" Name="GWT"\s*\/>/,
      ],
      [
        "puts both programs there",
        /<ComponentGroup Id="ProductComponents" Directory="INSTALLFOLDER">(?=[\s\S]*?Name="gwt\.exe")(?=[\s\S]*?Name="gwtd\.exe")[\s\S]*?<\/ComponentGroup>/,
      ],
      [
        "adds the folder to the user's PATH, and takes only that part away again",
        /<Environment\b(?=[^>]*\bName="PATH")(?=[^>]*\bValue="\[INSTALLFOLDER\]")(?=[^>]*\bPart="last")(?![^>]*\bSystem="yes")(?![^>]*\bPermanent="yes")[^>]*\/>/,
      ],
      [
        "opens gwt from a Start menu shortcut with its icon",
        /<Shortcut\b(?=[^>]*\bName="GWT")(?=[^>]*\bTarget="\[#GwtExecutable\]")(?=[^>]*\bIcon="GwtIcon\.exe")[^>]*>/,
      ],
      [
        "removes the Start menu folder when it is uninstalled",
        /<RemoveFolder\b(?=[^>]*\bDirectory="ApplicationProgramsFolder")(?=[^>]*\bOn="uninstall")[^>]*\/>/,
      ],
      [
        "carries the GWT icon",
        /<Icon Id="GwtIcon\.exe" SourceFile="assets\/icons\/icon\.ico"\s*\/>/,
      ],
      ["shows the icon in Windows Settings", /<Property Id="ARPPRODUCTICON" Value="GwtIcon\.exe"\s*\/>/],
      [
        "looks for an older installation for all users",
        /<Property Id="GWT_LEGACY_PER_MACHINE_EXE">\s*<DirectorySearch\b[^>]*Path="\[ProgramFiles6432Folder\]GWT"[^>]*>\s*<FileSearch\b[^>]*Name="gwt\.exe"/,
      ],
      [
        "stops there when a person runs it, and says what to do",
        /<Launch\s+Condition="NOT GWT_LEGACY_PER_MACHINE_EXE OR GWT_ALLOW_LEGACY_MIGRATION = &quot;1&quot;"\s+Message="[^"]*Uninstall the existing GWT from Windows Settings[^"]*"/,
      ],
      [
        "lets gwt's own update pass",
        /<Property Id="GWT_ALLOW_LEGACY_MIGRATION" Secure="yes"\s*\/>/,
      ],
    ],
    wix
  );
  assert.ok(fs.existsSync(path.join(__dirname, "..", "assets", "icons", "icon.ico")));
});

run("macOS app is signed before it is packed, and notarized before it is uploaded", () => {
  // SPEC release/installer-and-update AC-066.
  const workflow = fs
    .readFileSync(path.join(__dirname, "..", ".github", "workflows", "release.yml"), "utf8")
    .replace(/\r\n/g, "\n");
  const job = workflow.slice(workflow.indexOf("\n  build-dmg:"));
  const step = (name) => {
    const start = job.indexOf(`      - name: ${name}\n`);
    assert.ok(start >= 0, `build-dmg must have the step "${name}"`);
    const end = job.indexOf("\n      - ", start + 1);
    return { start, text: job.slice(start, end < 0 ? undefined : end) };
  };
  // The one place that calls codesign to sign: with the identity of the
  // release and the time stamp of Apple.
  assertRulesNotice(
    [["signs with the identity and the time stamp", /codesign --force --timestamp --sign "\$GWT_CODESIGN_IDENTITY" "\$@"/]],
    fs.readFileSync(path.join(__dirname, "macos-sign.sh"), "utf8")
  );
  const sign = step("Sign app bundle");
  const signs = (target) =>
    new RegExp(
      `scripts/macos-sign\\.sh --options runtime \\\\\\s+${target}\\n`
    );
  // The app seals what is inside it, so its own signature comes last.
  const inside = ["dist/GWT\\.app/Contents/MacOS/gwtd", "dist/GWT\\.app/Contents/MacOS/gwt"];
  assertRulesNotice(
    [
      ["signs gwtd", signs(inside[0])],
      ["signs gwt", signs(inside[1])],
      ["signs the app", signs("dist/GWT\\.app")],
      ["checks the signatures", /codesign --verify --deep --strict [^\n]*dist\/GWT\.app/],
    ],
    sign.text
  );
  for (const program of inside) {
    assert.ok(
      sign.text.search(signs(program)) < sign.text.search(signs("dist/GWT\\.app")),
      "the programs are signed before the app"
    );
  }
  const notarize = step("Sign and notarize DMG");
  assertRulesNotice(
    [
      ["signs the DMG", /scripts\/macos-sign\.sh dist\/\$\{\{ matrix\.dmg_name \}\}/],
      ["submits it to Apple", /xcrun notarytool submit /],
      ["waits for the answer", /xcrun notarytool wait /],
      ["staples the ticket", /xcrun stapler staple /],
      ["checks the ticket", /xcrun stapler validate /],
      ["asks macOS whether the app would open", /spctl --assess --type execute [^\n]*dist\/GWT\.app/],
      [
        "asks macOS whether the DMG would open",
        /spctl --assess --type open --context context:primary-signature [^\n]*\\\s+dist\/\$\{\{ matrix\.dmg_name \}\}/,
      ],
    ],
    notarize.text
  );
  const order = [
    step("Create app bundle"),
    step("Prepare macOS signing keychain"),
    sign,
    step("Create DMG"),
    notarize,
    step("Upload artifact"),
  ].map(({ start }) => start);
  assert.deepEqual(order, [...order].sort((left, right) => left - right));
});

run("windows MSI packages the progress and result dialogs", () => {
  const wix = fs.readFileSync(path.join(__dirname, "..", "wix", "main.wxs"), "utf8");
  const release = fs.readFileSync(
    path.join(__dirname, "..", ".github", "workflows", "release.yml"),
    "utf8"
  );
  assert.match(wix, /<DialogRef Id="ProgressDlg"\s*\/>/);
  assert.match(wix, /<DialogRef Id="FatalError"\s*\/>/);
  assert.match(wix, /<Publish Dialog="ExitDialog" Control="Finish" Event="EndDialog" Value="Return"\s*\/>/);
  assert.match(release, /wix extension add -g WixToolset\.UI\.wixext\/\$env:WIX_VERSION/);
  assert.match(release, /wix build .* -ext WixToolset\.UI\.wixext\/\$env:WIX_VERSION .*wix\/main\.wxs/);
});

// The installer definition without its comments, so that a commented-out
// element does not count.
function installerDefinition() {
  return fs
    .readFileSync(path.join(__dirname, "..", "wix", "main.wxs"), "utf8")
    .replace(/<!--[\s\S]*?-->/g, "")
    .replace(/\s+/g, " ");
}

function wixAttributes(wix, tag, marker) {
  const element = (wix.match(new RegExp(`<${tag}\\b[^>]*>`, "g")) || []).find((found) =>
    found.includes(marker)
  );
  assert.ok(element, `wix/main.wxs must hold <${tag} ${marker}>`);
  return Object.fromEntries(
    [...element.matchAll(/([\w.]+)="([^"]*)"/g)].map(([, name, value]) => [
      name,
      value.replace(/&quot;/g, '"'),
    ])
  );
}

// SPEC installer-and-update AC-010, AC-067, AC-068
run("the windows MSI installs for one user with PATH, shortcut, icon and a clean removal", () => {
  const wix = installerDefinition();
  assert.equal(wixAttributes(wix, "Package", 'Name="GWT"').Scope, "perUser");
  assert.match(
    wix,
    /<StandardDirectory Id="LocalAppDataFolder"> <Directory Id="GwtProgramsFolder" Name="Programs"> <Directory Id="INSTALLFOLDER" Name="GWT" \/> <\/Directory> <\/StandardDirectory>/,
    "GWT must be installed in %LOCALAPPDATA%\\Programs\\GWT"
  );
  assert.match(wix, /<ComponentGroup Id="ProductComponents" Directory="INSTALLFOLDER">/);
  assert.equal(wixAttributes(wix, "File", 'Id="GwtExecutable"').Name, "gwt.exe");
  assert.equal(wixAttributes(wix, "File", 'Id="GwtdExecutable"').Name, "gwtd.exe");

  const { Id, ...userPath } = wixAttributes(wix, "Environment", 'Name="PATH"');
  assert.deepEqual(
    userPath,
    // No System="yes": the PATH of this user. No Permanent="yes": the
    // uninstall takes it out again.
    { Name: "PATH", Value: "[INSTALLFOLDER]", Action: "set", Part: "last" },
    `${Id} must add the install folder to the end of the user's PATH`
  );

  assert.match(
    wix,
    /<StandardDirectory Id="ProgramMenuFolder"> <Directory Id="ApplicationProgramsFolder"/
  );
  assert.match(wix, /<ComponentGroup Id="ShortcutComponents" Directory="ApplicationProgramsFolder">/);
  const shortcut = wixAttributes(wix, "Shortcut", 'Id="GwtStartMenuShortcut"');
  assert.equal(shortcut.Name, "GWT");
  assert.equal(shortcut.Target, "[#GwtExecutable]");

  assert.equal(
    wixAttributes(wix, "Icon", `Id="${shortcut.Icon}"`).SourceFile,
    "assets/icons/icon.ico"
  );
  assert.equal(wixAttributes(wix, "Property", 'Id="ARPPRODUCTICON"').Value, shortcut.Icon);
  assert.ok(fs.existsSync(path.join(__dirname, "..", "assets", "icons", "icon.ico")));

  assert.deepEqual(
    [...wix.matchAll(/<ComponentGroupRef Id="([^"]+)"/g)].map(([, id]) => id).sort(),
    ["ProductComponents", "ShortcutComponents"],
    "the files and the shortcut must both be installed"
  );
  const removal = wixAttributes(wix, "RemoveFolder", 'Directory="ApplicationProgramsFolder"');
  assert.equal(removal.On, "uninstall");
  assert.doesNotMatch(wix, /Permanent="yes"/, "nothing may stay after an uninstall");
});

// SPEC installer-and-update AC-011, AC-068, AC-073
run("the windows MSI stops beside a per-machine GWT unless the updater replaces it", () => {
  const wix = installerDefinition();
  assert.match(
    wix,
    /<Property Id="GWT_LEGACY_PER_MACHINE_EXE"> <DirectorySearch [^>]*Path="\[ProgramFiles6432Folder\]GWT"[^>]*> <FileSearch [^>]*Name="gwt\.exe" \/> <\/DirectorySearch> <\/Property>/,
    "the MSI must look for the per-machine gwt.exe in Program Files"
  );
  const launch = wixAttributes(wix, "Launch", "Condition=");
  assert.equal(
    launch.Condition,
    'NOT GWT_LEGACY_PER_MACHINE_EXE OR GWT_ALLOW_LEGACY_MIGRATION = "1"',
    "an MSI opened by hand must stop while the per-machine GWT is there"
  );
  for (const guidance of [
    "Program Files",
    "Uninstall the existing GWT from Windows Settings",
    "run this installer again",
  ]) {
    assert.ok(launch.Message.includes(guidance), `the stop must say: ${guidance}`);
  }

  // Only the updater lets it go on, with the property this definition reads.
  const migration = wixAttributes(wix, "Property", 'Id="GWT_ALLOW_LEGACY_MIGRATION"');
  assert.equal(migration.Secure, "yes", "the updater's value must reach the installation");
  assert.equal(migration.Value, undefined, "an MSI opened by hand must not allow it by itself");
  const updater = fs.readFileSync(
    path.join(__dirname, "..", "crates", "gwt-core", "src", "update.rs"),
    "utf8"
  );
  assert.ok(updater.includes('"GWT_ALLOW_LEGACY_MIGRATION=1".to_string()'));
});

run("release workflow packages gwtd alongside gwt", () => {
  const workflow = fs.readFileSync(
    path.join(__dirname, "..", ".github", "workflows", "release.yml"),
    "utf8"
  );
  assert.match(workflow, /--bin gwt --bin gwtd/);
  assert.match(workflow, /Compress-Archive -Path @\("dist\/gwt\.exe", "dist\/gwtd\.exe"\)/);
  assert.match(workflow, /tar -czf \$\{\{ matrix\.archive_name \}\} gwt gwtd/);
  assert.match(workflow, /Contents\/MacOS\/gwtd/);
});

run("tray icon decoder wires the embedded PNG on every host OS (SPEC #2920)", () => {
  // SPEC #2920 Phase 4 + 5: the legacy `native_window_icon()` helper
  // attached the GWT icon to a `tao::Window` for the wry WebView GUI
  // path. The tray-resident process no longer constructs a Window —
  // `main.rs` decodes the same `assets/icons/icon.png` into RGBA via
  // `load_tray_icon_rgba()` and hands it to `tray_icon::Icon::from_rgba`.
  // Pin both the decoder helper and the asset import so a regression
  // (renaming the helper or dropping the include_bytes!) is caught at
  // CI time.
  const mainRs = fs.readFileSync(
    path.join(__dirname, "..", "crates", "gwt", "src", "main.rs"),
    "utf8"
  );

  assert.match(
    mainRs,
    /fn load_tray_icon_rgba\(\) -> Option<\(Vec<u8>, u32, u32\)>/,
    "main.rs must expose load_tray_icon_rgba() so the tray icon decodes the embedded PNG cross-platform"
  );
  assert.match(
    mainRs,
    /include_bytes!\("\.\.\/\.\.\/\.\.\/assets\/icons\/icon\.png"\)/,
    "load_tray_icon_rgba must embed assets/icons/icon.png at compile time"
  );
  assert.match(
    mainRs,
    /tray_icon::Icon::from_rgba/,
    "main.rs must hand the decoded RGBA bytes to tray_icon::Icon::from_rgba"
  );
});

run("macOS app bundle declares and ships the CFBundleIconFile resource", () => {
  const workflow = fs.readFileSync(
    path.join(__dirname, "..", ".github", "workflows", "release.yml"),
    "utf8"
  );
  assert.match(
    workflow,
    /<key>CFBundleIconFile<\/key>\s*\n\s*<string>icon<\/string>/,
    "build-dmg Info.plist must declare CFBundleIconFile=icon so macOS resolves the bundle icon"
  );
  assert.match(
    workflow,
    /mkdir -p dist\/GWT\.app\/Contents\/Resources/,
    "build-dmg must create Contents/Resources before copying icon.icns"
  );
  assert.match(
    workflow,
    /cp assets\/icons\/icon\.icns dist\/GWT\.app\/Contents\/Resources\/icon\.icns/,
    "build-dmg must copy assets/icons/icon.icns into Contents/Resources/icon.icns"
  );
});

run("macOS app bundle hides the Dock icon via LSUIElement=true (SPEC #2920)", () => {
  // SPEC #2920 FR-008: the tray-resident process must not show in the
  // macOS Dock or Cmd-Tab switcher. build-dmg owns the Info.plist
  // template, so the canonical assertion lives next to the bundle
  // resource checks above.
  const workflow = fs.readFileSync(
    path.join(__dirname, "..", ".github", "workflows", "release.yml"),
    "utf8"
  );
  assert.match(
    workflow,
    /<key>LSUIElement<\/key>\s*\n\s*<true\/>/,
    "build-dmg Info.plist must declare LSUIElement=true so the tray-resident process stays out of the Dock"
  );
});

run("macOS release workflow builds arch-specific GUI DMGs", () => {
  const workflow = fs.readFileSync(
    path.join(__dirname, "..", ".github", "workflows", "release.yml"),
    "utf8"
  );
  assert.match(
    workflow,
    /dmg_name:\s*gwt-macos-arm64\.dmg/,
    "build-dmg matrix must publish the Apple Silicon GUI installer as gwt-macos-arm64.dmg"
  );
  assert.match(
    workflow,
    /dmg_name:\s*gwt-macos-x86_64\.dmg/,
    "build-dmg matrix must publish the Intel Mac GUI installer as gwt-macos-x86_64.dmg"
  );
  assert.doesNotMatch(
    workflow,
    /gwt-macos-universal\.dmg/,
    "current release workflow must not publish the universal macOS GUI installer"
  );
  assert.match(
    workflow,
    /lipo -archs "dist\/GWT\.app\/Contents\/MacOS\/gwt"/,
    "build-dmg must verify the app bundle gwt binary architecture before upload"
  );
  assert.match(
    workflow,
    /lipo -archs "dist\/GWT\.app\/Contents\/MacOS\/gwtd"/,
    "build-dmg must verify the app bundle gwtd binary architecture before upload"
  );
});

run("Linux distribution ships a gwt.desktop shortcut (SPEC #2920)", () => {
  // SPEC #2920 FR-009: Linux distribution must include a .desktop file
  // that the user can drop into ~/.local/share/applications/ for the
  // application menu and into ~/.config/autostart/ via the Settings
  // page. The canonical template lives under dist/.
  const desktopPath = path.join(__dirname, "..", "dist", "gwt.desktop");
  assert.ok(
    fs.existsSync(desktopPath),
    "dist/gwt.desktop must exist so Linux portable archive can ship a Desktop Entry"
  );
  const contents = fs.readFileSync(desktopPath, "utf8");
  for (const requiredLine of [
    /^\[Desktop Entry\]/m,
    /^Type=Application/m,
    /^Name=GWT/m,
    /^Exec=gwt/m,
    /^Icon=gwt/m,
    /^Categories=.*Development.*/m,
    /^StartupNotify=false/m,
  ]) {
    assert.match(
      contents,
      requiredLine,
      `dist/gwt.desktop must include ${requiredLine}`
    );
  }
});

// Runs the packaging step itself, so a file that never reaches the archive is
// seen here and not by the person who unpacks it.
function packedFiles(runnerOs) {
  const workflow = fs.readFileSync(
    path.join(__dirname, "..", ".github", "workflows", "release.yml"),
    "utf8"
  );
  const step = workflow.match(
    /- name: Prepare artifact \(Unix\)[\s\S]*?run: \|\n((?: {10}.*\n)+)/
  );
  assert.ok(step, "release.yml must have the step that packs the Unix archives");
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "gwt-pack-"));
  try {
    const release = path.join(root, "target", "t", "release");
    for (const dir of [release, path.join(root, "dist"), path.join(root, "assets", "icons")]) {
      fs.mkdirSync(dir, { recursive: true });
    }
    fs.writeFileSync(path.join(release, "gwt"), "gwt");
    fs.writeFileSync(path.join(release, "gwtd"), "gwtd");
    for (const name of ["dist/gwt.desktop", "assets/icons/icon.png"]) {
      fs.copyFileSync(path.join(__dirname, "..", name), path.join(root, name));
    }
    const script = step[1]
      .replaceAll("${{ matrix.target }}", "t")
      .replaceAll("${{ matrix.archive_name }}", "packed.tar.gz");
    const options = {
      cwd: root,
      encoding: "utf8",
      env: { ...process.env, RUNNER_OS: runnerOs },
    };
    const packed = spawnSync("bash", ["-eo", "pipefail", "-c", script], options);
    assert.equal(packed.status, 0, packed.stderr);
    const listed = spawnSync("tar", ["-tzf", "dist/packed.tar.gz"], options);
    assert.equal(listed.status, 0, listed.stderr);
    return listed.stdout.trim().split("\n").sort();
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
}

if (process.platform !== "win32") {
  run("the Linux archive holds the application menu entry and its icon (SPEC #2920 FR-009)", () => {
    assert.deepEqual(packedFiles("Linux"), ["gwt", "gwt.desktop", "gwt.png", "gwtd"]);
    assert.deepEqual(packedFiles("macOS"), ["gwt", "gwtd"]);
  });
}

run("the README says how to reach the application menu and what the first Mac update shows", () => {
  for (const name of ["README.md", "README.ja.md"]) {
    const readme = fs.readFileSync(path.join(__dirname, "..", name), "utf8");
    assert.match(readme, /\.local\/share\/applications\/gwt\.desktop/, name);
    assert.match(readme, /hicolor\/512x512\/apps\/gwt\.png/, name);
    // installer-and-update FR-084: the one update that still names osascript.
    assert.match(readme, /v9\.186\.0[\s\S]{0,400}osascript[\s\S]{0,400}GWT\.app/, name);
  }
});

run("repository does not expose gwt through npm package metadata", () => {
  for (const relativePath of [
    "package.json",
    "pnpm-lock.yaml",
    "scripts/postinstall.cjs",
    "bin/gwt.cjs",
    "bin/gwtd.cjs",
    "bin/launcher.cjs",
  ]) {
    assert.equal(
      fs.existsSync(path.join(__dirname, "..", relativePath)),
      false,
      `${relativePath} must not exist after npm distribution removal`
    );
  }
});

run("frontend bundle check reads every module of the page", () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "gwt-bundle-check-"));
  try {
    const web = path.join(root, "crates", "gwt", "web");
    fs.mkdirSync(path.join(web, "react"), { recursive: true });
    fs.mkdirSync(path.join(root, "scripts"));
    const script = path.join(root, "scripts", "check-frontend-bundle.sh");
    fs.copyFileSync(path.join(__dirname, "check-frontend-bundle.sh"), script);
    const check = () => spawnSync("bash", [script], { encoding: "utf8" }).status;
    fs.writeFileSync(path.join(web, "app.js"), "export const ready = true;\n");
    fs.writeFileSync(path.join(web, "react", "islands.js"), "export {};\n");
    assert.equal(check(), 0, "modules that parse pass");
    // Nobody has to add a new module to a list first.
    const added = path.join(web, "added-later.js");
    fs.writeFileSync(added, "export const = 1;\n");
    assert.notEqual(check(), 0, "a new module that does not parse fails");
    fs.writeFileSync(added, "export {};\n");
    fs.writeFileSync(path.join(web, "react", "islands.js"), "export const = 1;\n");
    assert.notEqual(check(), 0, "the built React bundle is read too");
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

run("macos install scripts install and remove both public command shims", () => {
  const install = fs.readFileSync(
    path.join(__dirname, "..", "installers", "macos", "install.sh"),
    "utf8"
  );
  const uninstall = fs.readFileSync(
    path.join(__dirname, "..", "installers", "macos", "uninstall.sh"),
    "utf8"
  );

  assert.match(install, /gwt-macos-\$\{ARCH\}\.tar\.gz/);
  assert.match(install, /for BIN in gwt gwtd/);
  assert.match(install, /chmod \+x "\$INSTALL_DIR\/\$BIN"/);
  assert.match(install, /chmod \+x "\$INSTALL_DIR\/gwtctl"/);
  assert.match(uninstall, /for BIN in gwt gwtd gwtctl/);
  assert.match(uninstall, /rm -f "\$INSTALL_DIR\/\$BIN"/);
});

run("test all script keeps rust tests plus frontend release checks", () => {
  const testAll = fs.readFileSync(path.join(__dirname, "test-all.sh"), "utf8");
  assert.match(testAll, /test -p gwt-core -p gwt --all-features/);
  assert.match(testAll, /cargo\.exe/);
  assert.match(testAll, /bash scripts\/check-release-flow\.sh/);
});

run("release flow helper checks the shared frontend bundle and release assets", () => {
  const releaseFlow = fs.readFileSync(path.join(__dirname, "check-release-flow.sh"), "utf8");
  assert.match(releaseFlow, /scripts\/test_release_assets\.cjs/);
  assert.match(releaseFlow, /scripts\/check-frontend-bundle\.sh/);
  // Issue #4538: index.html boots the route bootstrap, which loads /app.js.
  assert.match(releaseFlow, /script type=\"module\" src=\"\/frontend-bootstrap\.js\"/);
  assert.match(releaseFlow, /"\/app\.js"/);
});

run("CI workflows call direct verification scripts and skip npm publish", () => {
  const lintWorkflow = fs.readFileSync(
    path.join(__dirname, "..", ".github", "workflows", "lint.yml"),
    "utf8"
  );
  const testWorkflow = fs.readFileSync(
    path.join(__dirname, "..", ".github", "workflows", "test.yml"),
    "utf8"
  );
  const releaseWorkflow = fs.readFileSync(
    path.join(__dirname, "..", ".github", "workflows", "release.yml"),
    "utf8"
  );
  const smokeTests = fs.readFileSync(
    path.join(__dirname, "run-frontend-smoke-tests.sh"),
    "utf8"
  );
  const unitTests = fs.readFileSync(
    path.join(__dirname, "run-frontend-unit-tests.sh"),
    "utf8"
  );
  assert.match(lintWorkflow, /bash scripts\/check-frontend-bundle\.sh/);
  assert.match(lintWorkflow, /bash scripts\/check-release-flow\.sh/);
  assert.match(testWorkflow, /node scripts\/test_release_assets\.cjs/);
  assert.doesNotMatch(releaseWorkflow, /publish-npm|npm publish|registry\.npmjs\.org|NPM_TOKEN/);
  for (const content of [smokeTests, unitTests]) {
    assert.doesNotMatch(content, /pnpm(?:\/action-setup| dlx|\b)/);
  }
});

run("CI runs every frontend test file", () => {
  // Issue #3143: test files that no CI command names never run, so a rot in
  // them stays green. Four were unwired in the 2026-07 audit and seven again
  // by 2026-12, so the wiring is asserted instead of audited.
  const root = path.join(__dirname, "..");
  const ciCommands = [
    "scripts/run-frontend-unit-tests.sh",
    "scripts/run-frontend-smoke-tests.sh",
    ".github/workflows/test.yml",
    ".github/workflows/lint.yml",
  ]
    .map((file) => fs.readFileSync(path.join(root, file), "utf8"))
    .join("\n");
  const unwired = ["crates/gwt/web/__tests__", "crates/gwt/web-react/__tests__"]
    .flatMap((dir) =>
      fs
        .readdirSync(path.join(root, dir))
        .filter((name) => name.endsWith(".test.mjs"))
        .map((name) => `${dir}/${name}`)
    )
    .filter((file) => !ciCommands.includes(file));
  assert.deepEqual(unwired, []);
});

run("Nightly CI proves the Rust suites with default parallelism three times", () => {
  const testWorkflow = fs.readFileSync(
    path.join(__dirname, "..", ".github", "workflows", "test.yml"),
    "utf8"
  );
  // Issue #4134 AC-1: the loop cost 2806s and was test.yml's critical path,
  // re-running on Windows a suite Linux had already run. It keeps its purpose
  // on the nightly schedule instead of on every pull request.
  assert.doesNotMatch(testWorkflow, /^ {2}test-windows-default-parallel:$/m);
  const nightlyWorkflow = fs.readFileSync(
    path.join(__dirname, "..", ".github", "workflows", "nightly.yml"),
    "utf8"
  );
  assert.doesNotMatch(nightlyWorkflow, /pull_request/);
  assert.match(nightlyWorkflow, /^ {2}test-windows-default-parallel:$/m);
  assert.match(nightlyWorkflow, /Remove-Item Env:RUST_TEST_THREADS/);
  assert.match(nightlyWorkflow, /1\.\.3 \| ForEach-Object/);
  assert.match(nightlyWorkflow, /cargo test -p gwt --lib --bin gwt --all-features/);
  // A scheduled run has no pull request to turn red, so the failure has to
  // reach a named destination or the schedule silently stops meaning anything.
  assert.match(nightlyWorkflow, /if: failure\(\)/);
  assert.match(nightlyWorkflow, /gh issue create/);
  // The three runs must share one job so they share one SHA and one runner.
  // Splitting them across jobs would let a green run and a red run coexist.
  const defaultParallelJob = nightlyWorkflow.slice(
    nightlyWorkflow.indexOf("  test-windows-default-parallel:"),
    nightlyWorkflow.indexOf("  test-windows-startup-tray:")
  );
  // Issue #4897: the suites invoke nextest and a real checkout gwtd. A warm
  // cache must not be the only thing supplying either prerequisite.
  const suiteBuildAt = defaultParallelJob.indexOf("--all-features --no-run");
  const nextestInstallAt = defaultParallelJob.indexOf("tool: cargo-nextest@0.9.146");
  assert.ok(
    nextestInstallAt >= 0 && nextestInstallAt < suiteBuildAt,
    "install cargo-nextest before building the suites that invoke it"
  );
  const daemonBuildAt = defaultParallelJob.indexOf("cargo build -p gwt --bin gwtd");
  assert.match(defaultParallelJob, /^ +run: cargo build -p gwt --bin gwtd\r?$/m);
  assert.ok(
    daemonBuildAt > suiteBuildAt &&
      daemonBuildAt < defaultParallelJob.indexOf("1..3 | ForEach-Object"),
    "build the operational checkout gwtd after the suites and before the timed loop"
  );
  assert.match(defaultParallelJob, /1\.\.3 \| ForEach-Object/);
  // The build must sit outside the timed loop, or the first iteration is
  // charged for the compile and a slow build reads as an unstable suite.
  assert.match(defaultParallelJob, /--all-features --no-run/);
  assert.ok(
    defaultParallelJob.indexOf("--all-features --no-run") <
      defaultParallelJob.indexOf("1..3 | ForEach-Object"),
    "the --no-run build must precede the timed three-run loop"
  );
  // `--bin gwt` is back since #4014 fixed the close-finalizer deadlock that
  // stalled it. `-p gwt-core` runs in a loop of its own
  // (process-env-thread-local-seam FR-008), so neither result hides the other.
  // Assert the loops' cargo invocations positively.
  const loopBody = defaultParallelJob.slice(
    defaultParallelJob.indexOf("1..3 | ForEach-Object")
  );
  const loopCommands = loopBody
    .split("\n")
    .map((line) => line.trim())
    .filter((line) => line.startsWith("cargo "));
  assert.deepStrictEqual(
    loopCommands,
    [
      "cargo test -p gwt --lib --bin gwt --all-features --no-fail-fast",
      "cargo test -p gwt-core --lib --all-features",
    ],
    "the timed loops must run exactly these targets under Windows default parallelism"
  );
  // The `--bin gwt` tests must be compiled outside the timed loop as well
  // (#4014), or its first iteration pays for that build.
  assert.match(
    defaultParallelJob,
    /cargo test -p gwt --lib --bin gwt --all-features --no-run/,
    "the --no-run build must cover the --bin gwt target the loop runs"
  );
  assert.equal(
    (loopBody.match(/1\.\.3 \| ForEach-Object/g) || []).length,
    2,
    "each suite must be proven three times"
  );
  assert.match(
    defaultParallelJob,
    /cargo test -p gwt-core --lib --all-features --no-run/,
    "the --no-run build must cover the gwt-core target as well"
  );
  assert.match(
    defaultParallelJob,
    /name: Prove the default-parallel gwt-core suite is stable\r?\n +if: \$\{\{ !cancelled\(\)/,
    "a red gwt loop must not skip the gwt-core loop"
  );
  for (const command of [
    "cargo test -p gwt-agent --lib real_bun_global_placeholder_fixture",
    "cargo test -p gwt-agent --lib package_runner_resolution_failure_still_emits_an_end_summary",
    "cargo test -p gwt --bin gwt real_bun_global_placeholder_fixture",
    "cargo test -p gwt --bin gwt command_prompt_agent_wrapper",
  ]) {
    assert.doesNotMatch(
      testWorkflow,
      new RegExp(`${command.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}.*--test-threads=1`)
    );
  }
});

run("README install guidance points to GUI-first release assets", () => {
  const readme = fs.readFileSync(path.join(__dirname, "..", "README.md"), "utf8");
  const readmeJa = fs.readFileSync(path.join(__dirname, "..", "README.ja.md"), "utf8");

  for (const doc of [readme, readmeJa]) {
    assert.match(doc, /gwt-macos-arm64\.dmg/);
    assert.match(doc, /gwt-macos-x86_64\.dmg/);
    assert.doesNotMatch(doc, /gwt-macos-universal\.dmg/);
    assert.match(doc, /gwt-windows-x86_64\.msi/);
    assert.match(doc, /gwt-linux-x86_64\.tar\.gz/);
    assert.match(doc, /bash scripts\/check-frontend-bundle\.sh/);
    assert.match(doc, /bash scripts\/check-release-flow\.sh/);
  }
});

run("windows MSI diagnostics are documented for launch failures", () => {
  const readme = fs.readFileSync(path.join(__dirname, "..", "README.md"), "utf8");
  const readmeJa = fs.readFileSync(path.join(__dirname, "..", "README.ja.md"), "utf8");

  for (const doc of [readme, readmeJa]) {
    assert.match(doc, /diagnose-windows-msi\.ps1/);
    assert.match(doc, /msiexec|Windows Installer/);
  }
});

run("windows MSI diagnostic script captures installer evidence", () => {
  const diagnosticScript = fs.readFileSync(
    path.join(__dirname, "diagnose-windows-msi.ps1"),
    "utf8"
  );

  for (const required of [
    "Get-FileHash",
    "Get-AuthenticodeSignature",
    "Zone.Identifier",
    "Start-Transcript",
    "msiexec.exe",
    "/L*V",
    "Get-ChildItem",
    "gwt.exe",
    "--version",
    "serve",
    "--no-open",
  ]) {
    assert.ok(
      diagnosticScript.includes(required),
      `diagnose-windows-msi.ps1 must include "${required}"`
    );
  }
});

run("portable tarball extraction installs the unix bundle", () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "gwt-release-test-"));
  const sourceDir = path.join(root, "source");
  const binDir = path.join(root, "bin");
  const archivePath = path.join(root, "gwt-linux-x86_64.tar.gz");
  fs.mkdirSync(sourceDir, { recursive: true });
  fs.writeFileSync(path.join(sourceDir, "gwt"), "unix-binary");
  fs.writeFileSync(path.join(sourceDir, "gwtd"), "unix-daemon");

  execFileSync("tar", ["-czf", archivePath, "-C", sourceDir, "gwt", "gwtd"]);

  installBundleFromArchive({
    archivePath,
    asset: path.basename(archivePath),
    binDir,
    platform: "linux",
  });

  assert.equal(fs.readFileSync(path.join(binDir, "gwt"), "utf8"), "unix-binary");
  assert.equal(fs.readFileSync(path.join(binDir, "gwtd"), "utf8"), "unix-daemon");
});

run("portable zip extraction installs the windows bundle", () => {
  if (process.platform !== "win32") {
    return;
  }

  const root = fs.mkdtempSync(path.join(os.tmpdir(), "gwt-release-test-"));
  const sourceDir = path.join(root, "source");
  const binDir = path.join(root, "bin");
  const archivePath = path.join(root, "gwt-windows-x86_64.zip");
  const sourceBinary = path.join(sourceDir, "gwt.exe");
  const sourceDaemon = path.join(sourceDir, "gwtd.exe");
  fs.mkdirSync(sourceDir, { recursive: true });
  fs.writeFileSync(sourceBinary, "windows-binary");
  fs.writeFileSync(sourceDaemon, "windows-daemon");

  execFileSync("powershell.exe", [
    "-NoProfile",
    "-NonInteractive",
    "-Command",
    `Compress-Archive -LiteralPath @('${sourceBinary.replace(/'/g, "''")}','${sourceDaemon.replace(/'/g, "''")}') -DestinationPath '${archivePath.replace(/'/g, "''")}' -Force`,
  ]);

  installBundleFromArchive({
    archivePath,
    asset: path.basename(archivePath),
    binDir,
    platform: "win32",
  });

  assert.equal(fs.readFileSync(path.join(binDir, "gwt.exe"), "utf8"), "windows-binary");
  assert.equal(fs.readFileSync(path.join(binDir, "gwtd.exe"), "utf8"), "windows-daemon");
});

run("portable zip extraction survives a broken PowerShell Archive module", () => {
  if (process.platform !== "win32") {
    return;
  }

  const root = fs.mkdtempSync(path.join(os.tmpdir(), "gwt-release-test-"));
  const sourceDir = path.join(root, "source");
  const binDir = path.join(root, "bin");
  const archivePath = path.join(root, "gwt-windows-x86_64.zip");
  const sourceBinary = path.join(sourceDir, "gwt.exe");
  const sourceDaemon = path.join(sourceDir, "gwtd.exe");
  fs.mkdirSync(sourceDir, { recursive: true });
  fs.writeFileSync(sourceBinary, "windows-binary");
  fs.writeFileSync(sourceDaemon, "windows-daemon");

  execFileSync("powershell.exe", [
    "-NoProfile",
    "-NonInteractive",
    "-Command",
    `Compress-Archive -LiteralPath @('${sourceBinary.replace(/'/g, "''")}','${sourceDaemon.replace(/'/g, "''")}') -DestinationPath '${archivePath.replace(/'/g, "''")}' -Force`,
  ]);

  const moduleRoot = path.join(root, "modules");
  const moduleDir = path.join(moduleRoot, "Microsoft.PowerShell.Archive");
  fs.mkdirSync(moduleDir, { recursive: true });
  fs.writeFileSync(
    path.join(moduleDir, "Microsoft.PowerShell.Archive.psd1"),
    [
      "@{",
      "  ModuleVersion = '9.9.9'",
      "  GUID = '11111111-1111-1111-1111-111111111111'",
      "  RootModule = 'Microsoft.PowerShell.Archive.psm1'",
      "  FunctionsToExport = @('Expand-Archive')",
      "}",
      "",
    ].join("\n")
  );
  fs.writeFileSync(
    path.join(moduleDir, "Microsoft.PowerShell.Archive.psm1"),
    [
      "function Expand-Archive { throw 'stub Expand-Archive should not run' }",
      "Export-ModuleMember -Function Expand-Archive",
      "",
    ].join("\n")
  );

  const previousModulePath = process.env.PSModulePath;
  process.env.PSModulePath = moduleRoot;
  try {
    installBundleFromArchive({
      archivePath,
      asset: path.basename(archivePath),
      binDir,
      platform: "win32",
    });
  } finally {
    if (previousModulePath === undefined) {
      delete process.env.PSModulePath;
    } else {
      process.env.PSModulePath = previousModulePath;
    }
  }

  assert.equal(fs.readFileSync(path.join(binDir, "gwt.exe"), "utf8"), "windows-binary");
  assert.equal(fs.readFileSync(path.join(binDir, "gwtd.exe"), "utf8"), "windows-daemon");
});

if (failed) {
  process.exit(1);
}

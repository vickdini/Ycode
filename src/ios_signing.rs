//! Signs an iOS release app for the App Store and packs it into an IPA,
//! without a Mac: code signatures with the apple-codesign crate, the
//! provisioning profile embedded, and entitlements from the profile and the
//! project.
//!
//! The certificate comes from Apple: `ycode ios signing-request` makes a
//! private key and a certificate signing request, which the developer uploads
//! at developer.apple.com (Certificates, Identifiers & Profiles, Apple
//! Distribution) from any browser; the downloaded `.cer`, the key, and an App
//! Store provisioning profile go in Ycode's signing folder, where
//! `ycode flutter build ipa` finds them.

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::SystemTime,
};

use apple_codesign::{
    SettingsScope, SigningSettings, UnifiedSigner,
    cryptography::{InMemoryPrivateKey, parse_pfx_data},
};
use x509_certificate::{CapturedX509Certificate, KeyInfoSigner, Sign, X509CertificateBuilder};

pub const USAGE: &str = "ycode ios signing-request [<folder>]";
const KEY_FILE: &str = "ycode-distribution.key";
const REQUEST_FILE: &str = "ycode-distribution.csr";

/// Ycode's signing folder: `%LOCALAPPDATA%\Ycode\signing`,
/// `~/Library/Application Support/Ycode/signing`, or `~/.local/share/ycode/signing`.
pub fn signing_dir() -> Result<PathBuf, String> {
    crate::flutter_install::data_dir()
        .map(|dir| dir.join("signing"))
        .ok_or_else(|| "Could not find Ycode's data folder.".into())
}

/// `ycode ios …`, with the arguments after `ios`.
pub fn run(mut args: impl Iterator<Item = std::ffi::OsString>) -> Result<std::process::ExitCode, String> {
    if args.next().is_none_or(|command| command != "signing-request") {
        return Err(format!("Usage: {USAGE}"));
    }
    let dir = match args.next() {
        Some(dir) => PathBuf::from(dir),
        None => signing_dir()?,
    };
    let (key, request) = signing_request(&dir)?;
    println!(
        "Wrote the private key {} and the certificate signing request {}.\n\
         At https://developer.apple.com/account/resources/certificates/add choose Apple Distribution, upload {}, \
         and save the certificate (.cer) it gives you in {}, with an App Store provisioning profile (.mobileprovision) \
         for your app's bundle identifier. Keep the key private: anyone with it can sign apps as you.",
        key.display(),
        request.display(),
        request.display(),
        dir.display()
    );
    Ok(std::process::ExitCode::SUCCESS)
}

/// Makes an RSA 2048 key, as Apple's certificates use, and a certificate
/// signing request for it in `dir`. Refuses to replace an existing key.
pub fn signing_request(dir: &Path) -> Result<(PathBuf, PathBuf), String> {
    use rsa::pkcs8::EncodePrivateKey;
    let key_path = dir.join(KEY_FILE);
    if key_path.exists() {
        return Err(format!(
            "{} already exists. Move it away first: certificates made from it stop working without it.",
            key_path.display()
        ));
    }
    let rsa = rsa::RsaPrivateKey::new(&mut rand::thread_rng(), 2048).map_err(|error| error.to_string())?;
    let der = rsa.to_pkcs8_der().map_err(|error| error.to_string())?;
    let key = InMemoryPrivateKey::from_pkcs8_der(der.as_bytes()).map_err(|error| error.to_string())?;
    let mut builder = X509CertificateBuilder::default();
    builder
        .subject()
        .append_common_name_utf8_string("Ycode Apple Distribution")
        .map_err(|error| format!("{error:?}"))?;
    let request = builder
        .create_certificate_signing_request(&key as &dyn KeyInfoSigner)
        .and_then(|request| request.encode_pem().map_err(Into::into))
        .map_err(|error| format!("Could not make the signing request: {error}"))?;
    fs::create_dir_all(dir).map_err(|error| format!("Could not create {}: {error}", dir.display()))?;
    let pem = pem::encode(&pem::Pem::new("PRIVATE KEY", der.as_bytes().to_vec()));
    write_private(&key_path, pem.as_bytes())?;
    let request_path = dir.join(REQUEST_FILE);
    fs::write(&request_path, request).map_err(|error| format!("Could not write {}: {error}", request_path.display()))?;
    Ok((key_path, request_path))
}

/// Writes a file only its owner can read, where the platform supports it.
fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
        .open(path)
        .and_then(|mut file| file.write_all(bytes))
        .map_err(|error| format!("Could not write {}: {error}", path.display()))
}

/// A provisioning profile's plist, signed by Apple.
pub struct Profile {
    pub path: PathBuf,
    pub name: String,
    pub team_id: String,
    /// `application-identifier`, such as `TEAMID.com.example.app` or `TEAMID.*`.
    pub app_id: String,
    pub entitlements: plist::Dictionary,
    pub expires: Option<SystemTime>,
    /// The DER certificates that may sign apps with this profile.
    pub certificates: Vec<Vec<u8>>,
    /// Development and ad hoc profiles list devices; App Store ones don't.
    pub lists_devices: bool,
    bytes: Vec<u8>,
}

impl Profile {
    /// Reads the plist inside the profile's CMS envelope. Its signature isn't
    /// checked: Apple checks the profile when the app is uploaded.
    pub fn read(path: &Path) -> Result<Self, String> {
        let bytes = fs::read(path).map_err(|error| format!("Could not read {}: {error}", path.display()))?;
        let start = find(&bytes, b"<?xml").ok_or_else(|| format!("{} is not a provisioning profile.", path.display()))?;
        let end = find(&bytes[start..], b"</plist>")
            .map(|end| start + end + "</plist>".len())
            .ok_or_else(|| format!("{} is not a provisioning profile.", path.display()))?;
        let plist = plist::Value::from_reader_xml(&bytes[start..end])
            .ok()
            .and_then(plist::Value::into_dictionary)
            .ok_or_else(|| format!("{} is not a provisioning profile.", path.display()))?;
        let entitlements = plist
            .get("Entitlements")
            .and_then(plist::Value::as_dictionary)
            .cloned()
            .unwrap_or_default();
        let text = |value: Option<&plist::Value>| value.and_then(plist::Value::as_string).unwrap_or("").to_owned();
        Ok(Self {
            path: path.to_path_buf(),
            name: text(plist.get("Name")),
            team_id: text(
                plist
                    .get("TeamIdentifier")
                    .and_then(plist::Value::as_array)
                    .and_then(|teams| teams.first()),
            ),
            app_id: text(entitlements.get("application-identifier")),
            expires: plist
                .get("ExpirationDate")
                .and_then(plist::Value::as_date)
                .map(SystemTime::from),
            certificates: plist
                .get("DeveloperCertificates")
                .and_then(plist::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|certificate| certificate.as_data().map(<[u8]>::to_vec))
                .collect(),
            lists_devices: plist.contains_key("ProvisionedDevices") || plist.contains_key("ProvisionsAllDevices"),
            entitlements,
            bytes,
        })
    }

    /// Whether the profile's app identifier covers `bundle_id`.
    pub fn covers(&self, bundle_id: &str) -> bool {
        let Some(pattern) = self.app_id.strip_prefix(&format!("{}.", self.team_id)) else {
            return false;
        };
        match pattern.strip_suffix('*') {
            Some(prefix) => bundle_id.starts_with(prefix),
            None => pattern == bundle_id,
        }
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}

/// A signing certificate and its private key.
pub struct Identity {
    pub certificate: CapturedX509Certificate,
    key: InMemoryPrivateKey,
}

impl Identity {
    /// From a PKCS #12 file (`.p12`) with `password`.
    pub fn from_p12(path: &Path, password: &str) -> Result<Self, String> {
        let bytes = fs::read(path).map_err(|error| format!("Could not read {}: {error}", path.display()))?;
        let (certificate, key) =
            parse_pfx_data(&bytes, password).map_err(|error| format!("Could not open {}: {error}", path.display()))?;
        Ok(Self { certificate, key })
    }

    /// From a certificate (`.cer`, DER or PEM) and a PKCS #8 key (PEM or DER).
    pub fn from_files(certificate: &Path, key: &Path) -> Result<Self, String> {
        let certificate = read_certificate(certificate)?;
        let bytes = fs::read(key).map_err(|error| format!("Could not read {}: {error}", key.display()))?;
        let der = match pem::parse(&bytes) {
            Ok(pem) if pem.tag() == "PRIVATE KEY" => pem.into_contents(),
            Ok(pem) => return Err(format!("{} holds a {}, not a PKCS #8 private key.", key.display(), pem.tag())),
            Err(_) => bytes,
        };
        let key_value =
            InMemoryPrivateKey::from_pkcs8_der(&der).map_err(|error| format!("Could not read {}: {error}", key.display()))?;
        let identity = Self {
            certificate,
            key: key_value,
        };
        if !identity.matches() {
            return Err(format!("{} is not the key of that certificate.", key.display()));
        }
        Ok(identity)
    }

    fn matches(&self) -> bool {
        self.key.public_key_data() == self.certificate.public_key_data()
    }
}

fn read_certificate(path: &Path) -> Result<CapturedX509Certificate, String> {
    let bytes = fs::read(path).map_err(|error| format!("Could not read {}: {error}", path.display()))?;
    CapturedX509Certificate::from_der(bytes.clone())
        .or_else(|_| CapturedX509Certificate::from_pem(&bytes))
        .map_err(|error| format!("Could not read the certificate {}: {error}", path.display()))
}

/// The certificate and App Store profile for `bundle_id` in `dir`: a profile
/// without devices that covers the bundle identifier and hasn't expired, a
/// certificate it lists, and that certificate's key (`.key`) or a `.p12` with
/// the password in `YCODE_P12_PASSWORD`.
pub fn find_signing(dir: &Path, bundle_id: &str) -> Result<(Identity, Profile), String> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|error| format!("Could not read the signing folder {}: {error}", dir.display()))?
        .flatten()
        .map(|entry| entry.path())
        .collect();
    files.sort();
    let extension = |path: &Path| path.extension().and_then(|ext| ext.to_str()).map(str::to_ascii_lowercase);
    let now = SystemTime::now();
    let profiles: Vec<Profile> = files
        .iter()
        .filter(|path| extension(path).as_deref() == Some("mobileprovision"))
        .filter_map(|path| Profile::read(path).ok())
        .filter(|profile| !profile.lists_devices && profile.covers(bundle_id))
        .filter(|profile| profile.expires.is_none_or(|expires| expires > now))
        .collect();
    if profiles.is_empty() {
        return Err(format!(
            "No App Store provisioning profile for {bundle_id} in {}. Make one at https://developer.apple.com/account/resources/profiles/add (App Store Connect) and save it there.",
            dir.display()
        ));
    }
    let keys: Vec<&PathBuf> = files.iter().filter(|path| extension(path).as_deref() == Some("key")).collect();
    let password = std::env::var("YCODE_P12_PASSWORD").unwrap_or_default();
    let mut identities = Vec::new();
    for path in &files {
        match extension(path).as_deref() {
            Some("cer" | "pem" | "crt") => {
                if let Some(identity) = keys.iter().find_map(|key| Identity::from_files(path, key).ok()) {
                    identities.push(identity);
                }
            }
            Some("p12" | "pfx") => {
                if let Ok(identity) = Identity::from_p12(path, &password) {
                    identities.push(identity);
                }
            }
            _ => {}
        }
    }
    for profile in profiles {
        if let Some(index) = identities.iter().position(|identity| {
            identity
                .certificate
                .encode_der()
                .is_ok_and(|der| profile.certificates.contains(&der))
        }) {
            return Ok((identities.swap_remove(index), profile));
        }
    }
    Err(format!(
        "No certificate in {} with its private key matches the App Store profile for {bundle_id}. Save the Apple Distribution certificate (.cer) from that profile next to the key from `ycode ios signing-request`, or a .p12 (password in YCODE_P12_PASSWORD).",
        dir.display()
    ))
}

/// The entitlements to sign the app with: the project's (`project`, from
/// its `.entitlements` file), then the profile's application identifier,
/// team, `get-task-allow`, and TestFlight keys, with the identifier's
/// wildcard replaced by `bundle_id`. Keys the profile doesn't grant fail.
pub fn entitlements(
    profile: &Profile,
    bundle_id: &str,
    project: Option<plist::Dictionary>,
) -> Result<plist::Dictionary, String> {
    let app_id = format!("{}.{bundle_id}", profile.team_id);
    let mut out = project.unwrap_or_default();
    for key in out.keys() {
        if !profile.entitlements.contains_key(key) {
            return Err(format!(
                "The app's entitlement {key} isn't in the provisioning profile {}. Turn on that capability for the app identifier at developer.apple.com and download the profile again.",
                profile.name
            ));
        }
    }
    for key in ["com.apple.developer.team-identifier", "get-task-allow", "beta-reports-active"] {
        if let Some(value) = profile.entitlements.get(key) {
            out.insert(key.into(), value.clone());
        }
    }
    out.insert("application-identifier".into(), plist::Value::String(app_id.clone()));
    // Wildcards in the profile's keychain groups and the like stand for the app.
    for value in out.values_mut() {
        replace_wildcard(value, &profile.team_id, &app_id);
    }
    Ok(out)
}

fn replace_wildcard(value: &mut plist::Value, team: &str, app_id: &str) {
    match value {
        plist::Value::String(text) if *text == format!("{team}.*") => *text = app_id.to_owned(),
        plist::Value::Array(items) => items.iter_mut().for_each(|item| replace_wildcard(item, team, app_id)),
        _ => {}
    }
}

/// Embeds the profile and signs `app` in place: its frameworks first, then
/// the app with `entitlements`.
pub fn sign_app(
    app: &Path,
    identity: &Identity,
    profile: &Profile,
    entitlements: &plist::Dictionary,
) -> Result<(), String> {
    fs::write(app.join("embedded.mobileprovision"), &profile.bytes).map_err(|error| error.to_string())?;
    let mut settings = SigningSettings::default();
    settings.set_signing_key(&identity.key, identity.certificate.clone());
    settings.chain_apple_certificates();
    settings.set_team_id(&profile.team_id);
    let mut xml = Vec::new();
    plist::Value::Dictionary(entitlements.clone())
        .to_writer_xml(&mut xml)
        .map_err(|error| error.to_string())?;
    settings
        .set_entitlements_xml(SettingsScope::Main, String::from_utf8_lossy(&xml))
        .map_err(|error| error.to_string())?;
    UnifiedSigner::new(settings)
        .sign_path_in_place(app)
        .map_err(|error| format!("Could not sign {}: {error}", app.display()))
}

/// Packs `app` as `Payload/<name>.app` in the IPA at `ipa`, keeping the
/// executables' Unix permissions.
pub fn write_ipa(app: &Path, ipa: &Path) -> Result<(), String> {
    let name = app
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("The app has no name.")?;
    let mut writer = crate::zip_archive::Writer::default();
    writer.directory("Payload/");
    add_dir(&mut writer, app, &format!("Payload/{name}/"))?;
    fs::write(ipa, writer.finish()).map_err(|error| format!("Could not write {}: {error}", ipa.display()))
}

fn add_dir(writer: &mut crate::zip_archive::Writer, dir: &Path, prefix: &str) -> Result<(), String> {
    writer.directory(prefix);
    let mut entries: Vec<_> = fs::read_dir(dir)
        .map_err(|error| format!("Could not read {}: {error}", dir.display()))?
        .flatten()
        .collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        if path.is_dir() {
            add_dir(writer, &path, &format!("{prefix}{name}/"))?;
        } else {
            let bytes = fs::read(&path).map_err(|error| format!("Could not read {}: {error}", path.display()))?;
            let executable = matches!(
                bytes.get(..4),
                Some([0xcf, 0xfa, 0xed, 0xfe] | [0xca, 0xfe, 0xba, 0xbe])
            );
            writer.file(&format!("{prefix}{name}"), &bytes, if executable { 0o755 } else { 0o644 });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A profile's plist in a fake envelope, as Apple's CMS wraps it.
    fn profile_bytes(app_id: &str, certificate: &[u8], devices: bool) -> Vec<u8> {
        let mut entitlements = plist::Dictionary::new();
        entitlements.insert("application-identifier".into(), app_id.into());
        entitlements.insert("com.apple.developer.team-identifier".into(), "TEAM123456".into());
        entitlements.insert("get-task-allow".into(), false.into());
        entitlements.insert("beta-reports-active".into(), true.into());
        entitlements.insert(
            "keychain-access-groups".into(),
            plist::Value::Array(vec!["TEAM123456.*".into()]),
        );
        entitlements.insert("aps-environment".into(), "production".into());
        let mut plist = plist::Dictionary::new();
        plist.insert("Name".into(), "Test App Store".into());
        plist.insert("TeamIdentifier".into(), plist::Value::Array(vec!["TEAM123456".into()]));
        plist.insert("Entitlements".into(), plist::Value::Dictionary(entitlements));
        plist.insert(
            "DeveloperCertificates".into(),
            plist::Value::Array(vec![plist::Value::Data(certificate.to_vec())]),
        );
        if devices {
            plist.insert("ProvisionedDevices".into(), plist::Value::Array(vec!["0000".into()]));
        }
        let mut xml = Vec::new();
        plist::Value::Dictionary(plist).to_writer_xml(&mut xml).unwrap();
        let mut bytes = vec![0x30, 0x82, 0x01, 0x00];
        bytes.extend(xml);
        bytes.extend([0xa0, 0x00]);
        bytes
    }

    #[test]
    fn signing_request_writes_a_key_that_matches_a_certificate() {
        let dir = tempfile::tempdir().unwrap();
        let (key, request) = signing_request(dir.path()).unwrap();
        assert!(fs::read_to_string(&request).unwrap().starts_with("-----BEGIN CERTIFICATE REQUEST-----"));
        assert!(fs::read_to_string(&key).unwrap().starts_with("-----BEGIN PRIVATE KEY-----"));
        assert!(signing_request(dir.path()).is_err(), "an existing key is kept");
    }

    #[test]
    fn finds_the_app_store_profile_and_its_identity() {
        let dir = tempfile::tempdir().unwrap();
        let (certificate, key) = apple_codesign::create_self_signed_code_signing_certificate(
            x509_certificate::KeyAlgorithm::Ecdsa(x509_certificate::EcdsaCurve::Secp256r1),
            apple_codesign::CertificateProfile::AppleDistribution,
            "TEAM123456",
            "Test",
            "US",
            chrono::Duration::days(30),
        )
        .unwrap();
        let der = certificate.encode_der().unwrap();
        fs::write(dir.path().join("dist.cer"), &der).unwrap();
        let pkcs8 = key.to_pkcs8_one_asymmetric_key_der();
        fs::write(dir.path().join("dist.key"), pem::encode(&pem::Pem::new("PRIVATE KEY", pkcs8.to_vec()))).unwrap();
        fs::write(dir.path().join("dev.mobileprovision"), profile_bytes("TEAM123456.*", &der, true)).unwrap();
        fs::write(dir.path().join("other.mobileprovision"), profile_bytes("TEAM123456.com.other", &der, false)).unwrap();
        assert!(find_signing(dir.path(), "com.example.app").is_err());
        fs::write(dir.path().join("store.mobileprovision"), profile_bytes("TEAM123456.com.example.*", &der, false))
            .unwrap();
        let (identity, profile) = find_signing(dir.path(), "com.example.app").unwrap();
        assert_eq!(profile.team_id, "TEAM123456");
        assert!(profile.path.ends_with("store.mobileprovision"));
        assert_eq!(identity.certificate.encode_der().unwrap(), der);

        let mut project = plist::Dictionary::new();
        project.insert("aps-environment".into(), "production".into());
        let granted = entitlements(&profile, "com.example.app", Some(project)).unwrap();
        assert_eq!(granted["application-identifier"].as_string(), Some("TEAM123456.com.example.app"));
        assert_eq!(granted["get-task-allow"].as_boolean(), Some(false));
        assert_eq!(granted["beta-reports-active"].as_boolean(), Some(true));
        assert_eq!(granted["aps-environment"].as_string(), Some("production"));
        assert!(!granted.contains_key("keychain-access-groups"));
        let mut extra = plist::Dictionary::new();
        extra.insert("com.apple.developer.icloud-services".into(), "CloudKit".into());
        assert!(entitlements(&profile, "com.example.app", Some(extra)).is_err());
    }

    /// Writes a self-signed distribution certificate, its key, and a stand-in
    /// App Store profile for `com.example.counter` to `YCODE_TEST_SIGNING_OUT`,
    /// to try signing without an Apple account:
    /// `YCODE_TEST_SIGNING_OUT=dir cargo test write_test_signing_folder -- --ignored`.
    #[test]
    #[ignore]
    fn write_test_signing_folder() {
        let dir = PathBuf::from(std::env::var_os("YCODE_TEST_SIGNING_OUT").expect("YCODE_TEST_SIGNING_OUT"));
        fs::create_dir_all(&dir).unwrap();
        let (certificate, key) = apple_codesign::create_self_signed_code_signing_certificate(
            x509_certificate::KeyAlgorithm::Rsa,
            apple_codesign::CertificateProfile::AppleDistribution,
            "TEAM123456",
            "Ycode Test",
            "US",
            chrono::Duration::days(30),
        )
        .unwrap();
        let der = certificate.encode_der().unwrap();
        fs::write(dir.join("test.cer"), &der).unwrap();
        let pkcs8 = key.to_pkcs8_one_asymmetric_key_der();
        fs::write(dir.join("test.key"), pem::encode(&pem::Pem::new("PRIVATE KEY", pkcs8.to_vec()))).unwrap();
        fs::write(
            dir.join("test.mobileprovision"),
            profile_bytes("TEAM123456.com.example.counter", &der, false),
        )
        .unwrap();
    }

    #[test]
    fn matches_bundle_identifiers() {
        let profile = |app_id: &str| Profile {
            path: PathBuf::new(),
            name: String::new(),
            team_id: "T".into(),
            app_id: app_id.into(),
            entitlements: plist::Dictionary::new(),
            expires: None,
            certificates: Vec::new(),
            lists_devices: false,
            bytes: Vec::new(),
        };
        assert!(profile("T.*").covers("com.a"));
        assert!(profile("T.com.a").covers("com.a"));
        assert!(!profile("T.com.a").covers("com.ab"));
        assert!(profile("T.com.*").covers("com.ab"));
        assert!(!profile("U.com.a").covers("com.a"));
    }
}

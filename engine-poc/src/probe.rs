//! The EME/DRM capability probe executed in the page after load.

/// Marker prefix so the Rust side can recognize probe output in dialogs.
pub const PROBE_PREFIX: &str = "ILLINOR-DRM-PROBE ";

/// JavaScript injected into the loaded page. It queries the Encrypted Media
/// Extensions API for the DRM key systems relevant to streaming services
/// (Widevine for Windows/Linux/Android, FairPlay for macOS/iOS, PlayReady
/// for Windows) and reports the result via `alert()`, which the Rust
/// JsdialogHandler captures and prints.
pub const PROBE_JS: &str = r#"
(async () => {
  const prefix = "ILLINOR-DRM-PROBE ";
  try {
    const config = [{
      initDataTypes: ['cenc'],
      videoCapabilities: [
        { contentType: 'video/mp4; codecs="avc1.42E01E"' },
        { contentType: 'video/webm; codecs="vp8,vorbis"' },
      ],
      audioCapabilities: [
        { contentType: 'audio/mp4; codecs="mp4a.40.2"' },
        { contentType: 'audio/webm; codecs="vp8,vorbis"' },
      ],
    }];
    const systems = [
      'com.widevine.alpha',   // Google Widevine (Windows, Linux, Android)
      'com.apple.fps',        // Apple FairPlay Streaming (macOS, iOS)
      'com.microsoft.playready', // Microsoft PlayReady (Windows)
    ];
    const results = [];
    for (const system of systems) {
      if (typeof navigator.requestMediaKeySystemAccess !== 'function') {
        results.push(system + ': EME API missing');
        continue;
      }
      try {
        await navigator.requestMediaKeySystemAccess(system, config);
        results.push(system + ': SUPPORTED');
      } catch (e) {
        results.push(system + ': ' + ((e && e.name) || String(e)));
      }
    }
    const report = {
      emeApi: typeof navigator.requestMediaKeySystemAccess === 'function',
      mediaSource: typeof window.MediaSource === 'function',
      encryptedMedia: typeof window.MediaEncryptedEvent !== 'undefined',
      userAgent: navigator.userAgent,
      results,
    };
    alert(prefix + JSON.stringify(report));
  } catch (e) {
    alert(prefix + 'error ' + ((e && e.message) || String(e)));
  }
})();
"#;

/// Pretty-prints the JSON probe report for the console.
pub fn format_result(json: &str) -> Vec<String> {
    // The report is a JSON object produced by PROBE_JS. Rather than pulling in
    // a JSON parser for a PoC, do light-touch extraction of the fields we care
    // about; fall back to the raw string if parsing fails.
    let mut lines = Vec::new();

    let field = |key: &str| -> Option<String> {
        let pat = format!("\"{key}\":");
        let start = json.find(&pat)? + pat.len();
        let rest = json[start..].trim_start();
        if rest.starts_with("true") {
            return Some("true".into());
        }
        if rest.starts_with("false") {
            return Some("false".into());
        }
        // String value
        if rest.starts_with('"') {
            let inner = &rest[1..];
            if let Some(end) = inner.find('"') {
                return Some(inner[..end].to_string());
            }
        }
        None
    };

    lines.push(format!(
        "EME API available: {}",
        field("emeApi").unwrap_or_else(|| "?".into())
    ));
    lines.push(format!(
        "MediaSource (MSE): {}",
        field("mediaSource").unwrap_or_else(|| "?".into())
    ));
    if let Some(ua) = field("userAgent") {
        lines.push(format!("Engine: {ua}"));
    }
    if let Some(start) = json.find("\"results\":[") {
        let rest = &json[start + "\"results\":[".len()..];
        let end = rest.find(']').unwrap_or(rest.len());
        for item in rest[..end].split("\",\"") {
            let item = item.trim_matches('"').trim_matches(',').trim();
            if !item.is_empty() {
                lines.push(format!("  {item}"));
            }
        }
    } else {
        lines.push(format!("Raw report: {json}"));
    }
    lines
}

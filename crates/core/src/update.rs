//! Check for updates: GitHub redirects the latest-release page to the tag of the newest release.

pub const HOST: &str = "github.com";
pub const PATH: &str = "/megayu/recwren/releases/latest";

pub type Version = (u32, u32, u32);

/// The version in a redirect such as `https://github.com/megayu/recwren/releases/tag/v0.2.0`.
pub fn version_from_location(location: &str) -> Option<Version> {
    let tag = location.trim().rsplit_once("/releases/tag/")?.1;
    parse(tag.trim_end_matches('/'))
}

pub fn parse(text: &str) -> Option<Version> {
    let mut parts = text.trim_start_matches(['v', 'V']).split('.');
    let mut next = || parts.next().map(|p| p.parse::<u32>().ok());
    let major = next()??;
    let minor = next().unwrap_or(Some(0))?;
    let patch = next().unwrap_or(Some(0))?;
    parts.next().is_none().then_some((major, minor, patch))
}

pub fn url(version: Version) -> String {
    format!(
        "https://{HOST}/megayu/recwren/releases/tag/v{}.{}.{}",
        version.0, version.1, version.2
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_version_of_the_redirect() {
        let cases = [
            ("https://github.com/megayu/recwren/releases/tag/v0.2.0", Some((0, 2, 0))),
            ("https://github.com/megayu/recwren/releases/tag/1.10", Some((1, 10, 0))),
            ("https://github.com/megayu/recwren/releases", None),
            ("https://github.com/megayu/recwren/releases/tag/v1.2.3-beta", None),
            ("https://github.com/megayu/recwren/releases/tag/v1.2.3.4", None),
        ];
        for (location, version) in cases {
            assert_eq!(version_from_location(location), version, "{location}");
        }
        assert!(parse("0.1.0") < parse("0.1.1"));
        assert!(parse("0.9.0") < parse("0.10.0"));
    }
}

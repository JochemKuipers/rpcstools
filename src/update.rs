use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use quick_xml::Reader;
use quick_xml::events::Event;

#[derive(Debug)]
pub struct UpdateRequest {
    pub rpcs3_dir: Option<PathBuf>,
    pub rpcs3_bin: Option<PathBuf>,
    pub title: Option<String>,
    pub download_only: bool,
    pub dry_run: bool,
}

pub fn run_update(_request: UpdateRequest) -> Result<()> {
    bail!("update is not implemented yet")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdatePackage {
    pub version: String,
    pub size: u64,
    pub sha1sum: String,
    pub url: String,
}

pub fn parse_titlepatch(xml: &str) -> Result<Vec<UpdatePackage>> {
    let trimmed = xml.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }

    let mut reader = Reader::from_str(trimmed);
    reader.config_mut().trim_text(true);
    let mut packages = Vec::new();

    loop {
        match reader.read_event() {
            Ok(Event::Empty(tag)) | Ok(Event::Start(tag)) if tag.name().as_ref() == b"package" => {
                packages.push(package_from_attrs(&tag)?);
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(err) => bail!("failed to parse titlepatch XML: {err}"),
        }
    }

    Ok(packages)
}

fn package_from_attrs(tag: &quick_xml::events::BytesStart<'_>) -> Result<UpdatePackage> {
    let mut version = None;
    let mut size = None;
    let mut sha1sum = None;
    let mut url = None;

    for attr in tag.attributes() {
        let attr = attr.context("invalid package attribute")?;
        let key = attr.key.as_ref();
        let value = attr
            .unescape_value()
            .context("invalid package attribute value")?
            .into_owned();
        match key {
            b"version" => version = Some(value),
            b"size" => size = Some(value.parse::<u64>().context("package size is not an integer")?),
            b"sha1sum" => sha1sum = Some(value),
            b"url" => url = Some(value),
            _ => {}
        }
    }

    Ok(UpdatePackage {
        version: version.context("package is missing version")?,
        size: size.context("package is missing size")?,
        sha1sum: sha1sum.context("package is missing sha1sum")?,
        url: url.context("package is missing url")?,
    })
}

pub fn packages_to_install(
    packages: &[UpdatePackage],
    installed_version: Option<&str>,
) -> Vec<UpdatePackage> {
    packages
        .iter()
        .filter(|pkg| match installed_version {
            Some(installed) => version_gt(&pkg.version, installed),
            None => true,
        })
        .cloned()
        .collect()
}

fn version_gt(left: &str, right: &str) -> bool {
    parse_version(left) > parse_version(right)
}

fn parse_version(value: &str) -> Vec<u32> {
    value
        .split('.')
        .map(|part| part.parse::<u32>().unwrap_or(0))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DARK_SOULS_XML: &str = r#"<?xml version='1.0' encoding='UTF-8'?>
<titlepatch status="alive" titleid="BLES01396"><tag name="BLES01396_T5" popup="true" signoff="true"><package version="01.06" size="388625952" sha1sum="4f5f137aa70419789d7d3d8dd64ee434e8950ed0" url="http://b0.ww.np.dl.playstation.net/tppkg/np/BLES01396/BLES01396_T5/1ec2a165f6cb0f9f/EP0700-BLES01396_00-PATCH20120920MAS-A0106-V0100-PE.pkg" ps3_system_ver="04.1000"/><package version="01.07" size="9929456" sha1sum="1b8481bb491402b041cd63ee635cf8019f3b4c97" url="http://b0.ww.np.dl.playstation.net/tppkg/np/BLES01396/BLES01396_T5/1ec2a165f6cb0f9f/EP0700-BLES01396_00-PATCH20121115MAS-A0107-V0100-PE.pkg" ps3_system_ver="04.1000"/><package version="01.08" size="9941296" sha1sum="c23ab760cbd97fe52375a28ca9ff7c11a6168fb3" url="http://b0.ww.np.dl.playstation.net/tppkg/np/BLES01396/BLES01396_T5/1ec2a165f6cb0f9f/EP0700-BLES01396_00-PATCH20130328MAS-A0108-V0100-PE.pkg" ps3_system_ver="04.1000"/><package version="01.09" size="9939120" sha1sum="4cfef11b686dd251015ccb39ab4ecf836b6a7643" url="http://b0.ww.np.dl.playstation.net/tppkg/np/BLES01396/BLES01396_T5/1ec2a165f6cb0f9f/EP0700-BLES01396_00-PATCH20130505MAS-A0109-V0100-PE.pkg" ps3_system_ver="04.1000"><paramsfo><TITLE>DARK SOULS</TITLE></paramsfo></package></tag></titlepatch>"#;

    #[test]
    fn parse_titlepatch_reads_sequential_packages() {
        let packages = parse_titlepatch(DARK_SOULS_XML).unwrap();
        let versions: Vec<_> = packages.iter().map(|p| p.version.as_str()).collect();
        assert_eq!(versions, ["01.06", "01.07", "01.08", "01.09"]);
        assert_eq!(packages[0].size, 388625952);
        assert_eq!(packages[3].sha1sum, "4cfef11b686dd251015ccb39ab4ecf836b6a7643");
    }

    #[test]
    fn planner_skips_packages_already_covered_by_app_ver() {
        let packages = parse_titlepatch(DARK_SOULS_XML).unwrap();
        let planned = packages_to_install(&packages, Some("01.08"));
        let versions: Vec<_> = planned.iter().map(|p| p.version.as_str()).collect();
        assert_eq!(versions, ["01.09"]);
    }
}

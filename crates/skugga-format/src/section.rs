//! Tagged sections, the payload of config and manifest files (format.md section 4).

use crate::bytes::Reader;
use crate::{Feature, FormatError};

/// Section bodies are padded with zeros to a multiple of this.
const ALIGNMENT: usize = 8;
const FLAG_CRITICAL: u16 = 1;

/// What the format says about one section tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SectionSpec {
    pub tag: u16,
    pub critical: bool,
    pub repeatable: bool,
}

/// A section with a known tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Section<'a> {
    pub tag: u16,
    pub body: &'a [u8],
}

/// Appends a section, including its padding.
pub fn write_section(out: &mut Vec<u8>, spec: &SectionSpec, body: &[u8]) {
    let flags = if spec.critical { FLAG_CRITICAL } else { 0 };
    out.extend_from_slice(&spec.tag.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&(body.len() as u64).to_le_bytes());
    out.extend_from_slice(body);
    out.resize(out.len() + padding(body.len()), 0);
}

/// Splits a payload into its sections and returns those listed in `known`.
///
/// `known` is in file order: sections in any other order are refused, so each content has one
/// encoding. Unknown sections may appear anywhere; they are skipped, or refused if critical.
/// `max_sections` counts them too.
pub fn parse_sections<'a>(
    payload: &'a [u8],
    known: &[SectionSpec],
    max_sections: usize,
) -> Result<Vec<Section<'a>>, FormatError> {
    let mut reader = Reader::new(payload);
    let mut sections = Vec::new();
    let mut count = 0;
    let mut allowed = known;
    while !reader.is_empty() {
        if count == max_sections {
            return Err(FormatError::corrupt("too many sections"));
        }
        count += 1;
        let (critical, section) = read_section(&mut reader)?;
        if known.iter().any(|spec| spec.tag == section.tag) {
            allowed = accept(allowed, critical, section.tag)?;
            sections.push(section);
        } else if critical {
            let what = Feature::Section(section.tag);
            return Err(FormatError::Unsupported { what });
        }
    }
    Ok(sections)
}

fn read_section<'a>(reader: &mut Reader<'a>) -> Result<(bool, Section<'a>), FormatError> {
    let tag = reader.u16()?;
    let flags = reader.u16()?;
    if flags & !FLAG_CRITICAL != 0 {
        return Err(FormatError::corrupt("reserved section flag is set"));
    }
    reader.zeros(4)?;
    let len = usize::try_from(reader.u64()?)
        .map_err(|_| FormatError::corrupt("section is longer than the file"))?;
    let body = reader.take(len)?;
    reader.zeros(padding(len))?;
    Ok((flags == FLAG_CRITICAL, Section { tag, body }))
}

/// Checks a known section against those still allowed and returns what may follow it.
fn accept(
    allowed: &[SectionSpec],
    critical: bool,
    tag: u16,
) -> Result<&[SectionSpec], FormatError> {
    let position = allowed
        .iter()
        .position(|spec| spec.tag == tag)
        .ok_or(FormatError::corrupt("section is repeated or out of order"))?;
    let spec = allowed[position];
    if spec.critical != critical {
        return Err(FormatError::corrupt("section has the wrong critical flag"));
    }
    let next = if spec.repeatable {
        position
    } else {
        position + 1
    };
    Ok(&allowed[next..])
}

const fn padding(len: usize) -> usize {
    len.wrapping_neg() % ALIGNMENT
}

#[cfg(test)]
mod tests;

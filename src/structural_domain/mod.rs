//! Domain types for canonical structural values.
//!
//! This module owns structural identity. It does not depend on parsing,
//! persistence, transport, or repository lifecycle domains.

use std::fmt;

const FORMAT_MAGIC: &[u8] = b"fastcq.structural-object.v1\0";
const MAX_DECODED_NODE_COUNT: usize = 1_000_000;
const MAX_DECODED_DEPTH: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityPart(String);

impl IdentityPart {
    pub fn new(value: impl Into<String>) -> Result<Self, StructuralError> {
        let value = value.into();
        if value.is_empty() || value.contains('\0') {
            return Err(StructuralError::InvalidIdentityPart);
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NormalizationProfile {
    Structural,
    SemanticOriented,
    Lossless,
    Custom(IdentityPart),
}

impl NormalizationProfile {
    fn canonical_tag(&self) -> u8 {
        match self {
            Self::Structural => 0,
            Self::SemanticOriented => 1,
            Self::Lossless => 2,
            Self::Custom(_) => 3,
        }
    }

    fn custom_name(&self) -> Option<&str> {
        match self {
            Self::Custom(name) => Some(name.as_str()),
            _ => None,
        }
    }
}

/// Identity inputs that define the interpretation of an encoded syntax tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructuralFormat {
    format_version: IdentityPart,
    language: IdentityPart,
    grammar: IdentityPart,
    profile: NormalizationProfile,
}

impl StructuralFormat {
    pub fn new(
        format_version: IdentityPart,
        language: IdentityPart,
        grammar: IdentityPart,
        profile: NormalizationProfile,
    ) -> Self {
        Self {
            format_version,
            language,
            grammar,
            profile,
        }
    }

    pub fn grammar_identity(&self) -> &str {
        self.grammar.as_str()
    }
}

/// A normalized syntax node. Children are ordered and fields are part of identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructuralNode {
    node_type: IdentityPart,
    field: Option<IdentityPart>,
    value: Vec<u8>,
    children: Vec<StructuralNode>,
}

impl StructuralNode {
    pub fn new(
        node_type: IdentityPart,
        field: Option<IdentityPart>,
        value: Vec<u8>,
        children: Vec<Self>,
    ) -> Self {
        Self {
            node_type,
            field,
            value,
            children,
        }
    }

    pub fn node_type(&self) -> &str {
        self.node_type.as_str()
    }

    pub fn field(&self) -> Option<&str> {
        self.field.as_ref().map(IdentityPart::as_str)
    }

    pub fn value(&self) -> &[u8] {
        &self.value
    }

    pub fn children(&self) -> &[StructuralNode] {
        &self.children
    }

    pub(crate) fn children_mut(&mut self) -> &mut Vec<StructuralNode> {
        &mut self.children
    }

    pub fn canonical_bytes(&self, format: &StructuralFormat) -> Vec<u8> {
        let mut output = Vec::new();
        output.extend_from_slice(FORMAT_MAGIC);
        write_part(&mut output, format.format_version.as_str().as_bytes());
        write_part(&mut output, format.language.as_str().as_bytes());
        write_part(&mut output, format.grammar.as_str().as_bytes());
        output.push(format.profile.canonical_tag());
        if let Some(name) = format.profile.custom_name() {
            write_part(&mut output, name.as_bytes());
        }
        self.write_canonical(&mut output);
        output
    }

    pub fn structural_hash(&self, format: &StructuralFormat) -> [u8; 32] {
        *blake3::hash(&self.canonical_bytes(format)).as_bytes()
    }

    /// Decode the canonical wire format used for structural storage.
    pub fn from_canonical_bytes(bytes: &[u8]) -> Result<(StructuralFormat, Self), StructuralError> {
        let mut reader = CanonicalReader {
            bytes,
            offset: 0,
            node_count: 0,
        };
        if !reader.take(FORMAT_MAGIC.len())?.eq(FORMAT_MAGIC) {
            return Err(StructuralError::InvalidEncoding);
        }
        let format_version = reader.identity_part()?;
        let language = reader.identity_part()?;
        let grammar = reader.identity_part()?;
        let profile = match reader.byte()? {
            0 => NormalizationProfile::Structural,
            1 => NormalizationProfile::SemanticOriented,
            2 => NormalizationProfile::Lossless,
            3 => NormalizationProfile::Custom(reader.identity_part()?),
            _ => return Err(StructuralError::InvalidEncoding),
        };
        let format = StructuralFormat::new(format_version, language, grammar, profile);
        let root = reader.node(0)?;
        if reader.offset != bytes.len() {
            return Err(StructuralError::InvalidEncoding);
        }
        Ok((format, root))
    }

    fn write_canonical(&self, output: &mut Vec<u8>) {
        write_part(output, self.node_type.as_str().as_bytes());
        match &self.field {
            Some(field) => {
                output.push(1);
                write_part(output, field.as_str().as_bytes());
            }
            None => output.push(0),
        }
        write_part(output, &self.value);
        write_u64(output, self.children.len() as u64);
        for child in &self.children {
            child.write_canonical(output);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StructuralError {
    InvalidIdentityPart,
    InvalidEncoding,
    DecodeLimitExceeded,
}

impl fmt::Display for StructuralError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidIdentityPart => formatter
                .write_str("structural identity parts must be non-empty and must not contain NUL"),
            Self::InvalidEncoding => formatter.write_str("invalid canonical structural encoding"),
            Self::DecodeLimitExceeded => {
                formatter.write_str("canonical structural encoding exceeds decoder limits")
            }
        }
    }
}

struct CanonicalReader<'a> {
    bytes: &'a [u8],
    offset: usize,
    node_count: usize,
}

impl CanonicalReader<'_> {
    fn take(&mut self, length: usize) -> Result<&[u8], StructuralError> {
        let end = self
            .offset
            .checked_add(length)
            .ok_or(StructuralError::InvalidEncoding)?;
        let slice = self
            .bytes
            .get(self.offset..end)
            .ok_or(StructuralError::InvalidEncoding)?;
        self.offset = end;
        Ok(slice)
    }

    fn byte(&mut self) -> Result<u8, StructuralError> {
        Ok(self.take(1)?[0])
    }

    fn u64(&mut self) -> Result<u64, StructuralError> {
        let bytes: [u8; 8] = self
            .take(8)?
            .try_into()
            .map_err(|_| StructuralError::InvalidEncoding)?;
        Ok(u64::from_le_bytes(bytes))
    }

    fn part_bytes(&mut self) -> Result<Vec<u8>, StructuralError> {
        let length =
            usize::try_from(self.u64()?).map_err(|_| StructuralError::DecodeLimitExceeded)?;
        if length > self.bytes.len().saturating_sub(self.offset) {
            return Err(StructuralError::InvalidEncoding);
        }
        Ok(self.take(length)?.to_vec())
    }

    fn identity_part(&mut self) -> Result<IdentityPart, StructuralError> {
        let bytes = self.part_bytes()?;
        let value = String::from_utf8(bytes).map_err(|_| StructuralError::InvalidEncoding)?;
        IdentityPart::new(value)
    }

    fn node(&mut self, depth: usize) -> Result<StructuralNode, StructuralError> {
        if depth > MAX_DECODED_DEPTH {
            return Err(StructuralError::DecodeLimitExceeded);
        }
        self.node_count = self
            .node_count
            .checked_add(1)
            .ok_or(StructuralError::DecodeLimitExceeded)?;
        if self.node_count > MAX_DECODED_NODE_COUNT {
            return Err(StructuralError::DecodeLimitExceeded);
        }
        let node_type = self.identity_part()?;
        let field = match self.byte()? {
            0 => None,
            1 => Some(self.identity_part()?),
            _ => return Err(StructuralError::InvalidEncoding),
        };
        let value = self.part_bytes()?;
        let child_count =
            usize::try_from(self.u64()?).map_err(|_| StructuralError::DecodeLimitExceeded)?;
        if child_count > MAX_DECODED_NODE_COUNT.saturating_sub(self.node_count) {
            return Err(StructuralError::DecodeLimitExceeded);
        }
        let mut children = Vec::with_capacity(child_count);
        for _ in 0..child_count {
            children.push(self.node(depth + 1)?);
        }
        Ok(StructuralNode::new(node_type, field, value, children))
    }
}

impl std::error::Error for StructuralError {}

fn write_part(output: &mut Vec<u8>, bytes: &[u8]) {
    write_u64(output, bytes.len() as u64);
    output.extend_from_slice(bytes);
}

fn write_u64(output: &mut Vec<u8>, value: u64) {
    output.extend_from_slice(&value.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(value: &str) -> IdentityPart {
        IdentityPart::new(value).unwrap()
    }

    fn format(profile: NormalizationProfile) -> StructuralFormat {
        StructuralFormat::new(
            part("format-v1"),
            part("rust"),
            part("tree-sitter-rust-0.24"),
            profile,
        )
    }

    fn identifier(value: &[u8]) -> StructuralNode {
        StructuralNode::new(part("identifier"), None, value.to_vec(), Vec::new())
    }

    #[test]
    fn canonical_encoding_and_hash_are_deterministic() {
        let left = identifier(b"validate");
        let right = identifier(b"validate");
        let format = format(NormalizationProfile::Structural);
        assert_eq!(
            left.canonical_bytes(&format),
            right.canonical_bytes(&format)
        );
        assert_eq!(
            left.structural_hash(&format),
            right.structural_hash(&format)
        );
    }

    #[test]
    fn format_grammar_language_and_profile_are_hash_domains() {
        let node = identifier(b"validate");
        let structural = format(NormalizationProfile::Structural);
        let lossless = format(NormalizationProfile::Lossless);
        assert_ne!(
            node.structural_hash(&structural),
            node.structural_hash(&lossless)
        );

        let other_grammar = StructuralFormat::new(
            part("format-v1"),
            part("rust"),
            part("tree-sitter-rust-new"),
            NormalizationProfile::Structural,
        );
        assert_ne!(
            node.structural_hash(&structural),
            node.structural_hash(&other_grammar)
        );
    }

    #[test]
    fn child_order_and_fields_are_part_of_structural_identity() {
        let left = StructuralNode::new(
            part("call"),
            Some(part("body")),
            Vec::new(),
            vec![identifier(b"a"), identifier(b"b")],
        );
        let reordered = StructuralNode::new(
            part("call"),
            Some(part("body")),
            Vec::new(),
            vec![identifier(b"b"), identifier(b"a")],
        );
        let other_field = StructuralNode::new(
            part("call"),
            Some(part("arguments")),
            Vec::new(),
            vec![identifier(b"a"), identifier(b"b")],
        );
        let format = format(NormalizationProfile::Structural);
        assert_ne!(
            left.structural_hash(&format),
            reordered.structural_hash(&format)
        );
        assert_ne!(
            left.structural_hash(&format),
            other_field.structural_hash(&format)
        );
    }

    #[test]
    fn canonical_parts_are_unambiguous_and_reject_nul() {
        let joined = StructuralNode::new(part("a"), None, b"bc".to_vec(), Vec::new());
        let split = StructuralNode::new(part("ab"), None, b"c".to_vec(), Vec::new());
        let format = format(NormalizationProfile::Structural);
        assert_ne!(
            joined.canonical_bytes(&format),
            split.canonical_bytes(&format)
        );
        assert_eq!(
            IdentityPart::new("bad\0value"),
            Err(StructuralError::InvalidIdentityPart)
        );
    }

    #[test]
    fn custom_profile_cannot_collide_with_a_builtin_profile() {
        let node = identifier(b"validate");
        let built_in = format(NormalizationProfile::Structural);
        let custom = format(NormalizationProfile::Custom(part("structural")));
        assert_ne!(
            node.canonical_bytes(&built_in),
            node.canonical_bytes(&custom)
        );
        assert_ne!(
            node.structural_hash(&built_in),
            node.structural_hash(&custom)
        );
    }

    #[test]
    fn canonical_ast_round_trips_and_rejects_trailing_or_truncated_bytes() {
        let format = format(NormalizationProfile::Custom(part("profile-x")));
        let tree = StructuralNode::new(
            part("function"),
            Some(part("declaration")),
            Vec::new(),
            vec![identifier(b"value")],
        );
        let bytes = tree.canonical_bytes(&format);
        let (decoded_format, decoded_tree) = StructuralNode::from_canonical_bytes(&bytes).unwrap();
        assert_eq!(decoded_format, format);
        assert_eq!(decoded_tree, tree);
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert_eq!(
            StructuralNode::from_canonical_bytes(&trailing),
            Err(StructuralError::InvalidEncoding)
        );
        assert!(StructuralNode::from_canonical_bytes(&bytes[..bytes.len() - 1]).is_err());
    }
}

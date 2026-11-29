use crate::common::Address as Addr;
/// The allowed modes.
pub enum Mode { A, B }
/// A spec.
#[derive(Serialize)]
pub struct Spec {
    /// The name of the thing.
    #[serde(rename = "name")]
    pub name: String,
    /// How many replicas.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replicas: Option<u32>,
    pub tags: Vec<String>,
    pub mode: Mode,
    pub address: Option<Addr>,
}

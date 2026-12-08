use super::*;

#[test]
fn unknown_capability_survives_a_wire_round_trip() {
    let wire = r#""futureCapability""#;
    let capability: Capability = serde_json::from_str(wire).unwrap();
    assert_eq!(capability, Capability::Unknown("futureCapability".into()));
    assert_eq!(capability.as_str(), "futureCapability");
    assert_eq!(serde_json::to_string(&capability).unwrap(), wire);
}

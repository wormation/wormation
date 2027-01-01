// Compiles proto/ with protox (pure Rust), so no `protoc` install is needed.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let proto_root = "../../proto";
    println!("cargo:rerun-if-changed={proto_root}");
    let fds = protox::compile(
        [
            "wormation/v1/assistant.proto",
            "wormation/v1/auth.proto",
            "wormation/v1/credential.proto",
            "wormation/v1/dashboard.proto",
            "wormation/v1/flow.proto",
            "wormation/v1/flow_package.proto",
            "wormation/v1/plugin.proto",
            "wormation/v1/run.proto",
            "wormation/v1/search.proto",
            "wormation/v1/system.proto",
            "wormation/v1/table.proto",
            "wormation/v1/kv.proto",
            "wormation/v1/team.proto",
            "wormation/v1/version.proto",
            "wormation/v1/workflow_chat.proto",
            "wormation/v1/workflow_endpoint.proto",
        ],
        [proto_root],
    )?;
    tonic_prost_build::configure().compile_fds(fds)?;
    Ok(())
}

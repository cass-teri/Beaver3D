# Beaver3D agent instructions

Control the running Beaver3D app through its MCP tools exclusively. Discover the tools and inspect `get_application_state` before changing the scene. If an operation is missing, extend the MCP or report the specific gap; do not fall back to desktop input or file dialogs unless the user explicitly requests it.

After completing each change, run the project build before reporting completion. On macOS, run `sh rust/build-macos.sh` from the repository root to build and package the app. On Windows, run `cargo build --release --locked --manifest-path rust/Cargo.toml`, then `python rust/tools/setup_mcp_bridge.py` to refresh the MCP bridge Claude uses. Never point an MCP client at an executable in `rust/target`: the client keeps it running and the next build cannot replace it. Report the build result and any unresolved failures.

After completing a roadmap item, mark it complete in `GOAL.md`. For an item with multiple deliverables, track completed deliverables with nested checkboxes and check off the parent item once all deliverables are complete.

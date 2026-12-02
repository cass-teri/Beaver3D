# Beaver3D link for Substance 3D Painter

The Python plugin connects Painter's current project to Beaver3D over an
authenticated loopback connection. It adds **File → Send to Beaver3D** and
**File → Append to Beaver3D**. Beaver's **Send to Painter** returns the edited
mesh to that project without replacing its editable material stack.

## Install

Use Painter's **Python → Plugins Folder** to locate its `python/plugins`
directory, then run from this checkout:

```powershell
python rust/tools/setup_painter_plugin.py --plugins-dir "C:/path/to/Painter/python/plugins"
```

The installer uses the checkout's OpenUSD Python runtime. For another runtime,
add `--python "C:/path/to/python.exe"` (it must have `pxr` installed). It copies
the plugin and helpers; it does not copy project files, licensed resources or
Painter's implementation. Run the installer again after updating the bridge.

The plugin is a single `beaver3d` folder in `python/plugins`, holding the entry
point (`__init__.py`), its helper modules and `config.json`. Painter lists every
module or folder in `python/plugins` as a plugin, so nothing else is installed
there. For manual ZIP installation, extract the whole `beaver3d` folder directly
into `python/plugins`.

Earlier versions installed `beaver3d.py` beside a `beaver3d_support` folder.
Painter listed that helper folder as a second plugin, and enabling it failed
with `AttributeError: module 'beaver3d_support' has no attribute 'start_plugin'`.
The installer removes both. If you install manually, delete them yourself.
Rerun the installer to repair any incomplete installation, then restart Painter
and enable **Python → beaver3d**.

Enable **Python → beaver3d** in Painter and **Plugins → MCP Server** in
Beaver3D. The plugin supports PySide6 and PySide2. Current Painter with the
public layer-stack API and `project.get_uuid()` is required. The Painter remote
scripting launch flag is unnecessary for plugin-mediated transfers.

## Round trip

1. Save the Painter project once to establish its source path. Subsequent
   unsaved Painter edits are exported as they currently appear; the plugin
   never saves or closes the project.
2. Choose **Send to Beaver3D**, or **Append to Beaver3D** to add models. Open
   refuses to discard unsaved Beaver changes. Painter exports the current mesh,
   evaluated maps and a read-only authoring inventory on its UI thread. USD
   conversion and the MCP request run in a worker; watch Beaver's import status.
3. Edit the mesh in Beaver and choose **Send to Painter**. Keep the linked
   Painter project open. Its project UUID is checked before any mesh change;
   missing Texture Sets are rejected. A moved project can be matched by UUID.
4. Painter reloads the mesh with stroke preservation. Its current layers, masks,
   generators, resources and shader settings remain authoritative. Later edits
   made in Painter are kept. Review the result and save it yourself.

The inventory carries Texture Set names, layer/effect hierarchy and node IDs,
visibility, masks, per-channel blending, available projection/geometry-mask
settings, source resource identifiers, procedural parameters and image inputs,
and the complete shader-instance settings. Unsupported inventory getters are
listed in `warnings`. Project identity and each set's inventory are retained
in USD custom data and Beaver's material JSON, including source packaging and
reevaluation. MCP `get_material` exposes these under `painter`.

## Boundaries

This version preserves native authoring data in the linked Painter project.
The inventory cannot reconstruct painted pixels or stroke history in a fresh
project. It is not a replacement for the user's `.spp`. No `.spp` archive or
procedural resource binary is embedded in Beaver.

Linked returns transfer geometry only: Beaver's material edits are not applied
over the Painter stack. **New project** retains the existing flattened OpenPBR
handoff and needs Painter's remote scripting service. Selective material edits,
portable reconstruction of supported procedural nodes, and Smart Material
transfers are future work, not features of this version. The evaluated export
currently uses one stack per Texture Set; shader-material layering needs a
separate export contract.

Changes to UVs/topology can affect stroke placement and mesh-dependent
generators; rebaking mesh maps is an explicit Painter step. Native layer data
preservation does not guarantee unchanged appearance after geometry changes.

The plugin publishes `painter-plugin.json` in Beaver's per-user settings
directory, with an ephemeral localhost port and random token. Only `status`,
`export` and `reload_mesh` operations are accepted. Socket workers queue work;
only the UI timer touches Painter. Queued expired requests are discarded, but
an asynchronous reload already started can finish after client cancellation.
Transfers stay in that directory's `PainterTransfers` folder for diagnosis;
users can remove old folders once imports have completed.

# Security policy

Security fixes target the current development branch and latest release. Older releases do not have a separate maintenance commitment.

## Reporting a vulnerability

Use the repository's **Security → Advisories → Report a vulnerability** action to report a suspected security issue privately. If that action is unavailable, open an issue asking the maintainer to enable private vulnerability reporting without including exploit details, sensitive files, or credentials.

Include the affected version or commit, operating system, steps to reproduce, likely impact, and a minimal example when possible. Allow time for the maintainer to investigate and coordinate a fix before publishing details.

## Working with scene files

Scene import can invoke OpenUSD, Blender, or Substance 3D Painter, depending on the file type. These applications and runtimes have their own updates and security policies. Use trusted scene files and review imported external references. Distributed rendering sends scene data and embedded assets to configured SSH workers, which should be trusted with that data.

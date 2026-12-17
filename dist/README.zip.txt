UAIP MCP Bridge
===============

This archive contains the MCP bridge for the Unreal AI Integration Platform (UAIP) plugin.

Files
-----
uaip-mcp-bridge.exe        The bridge executable (Windows x64).
compatibility.json         The UAIP plugin versions this bridge accepts.
config.json.example        An example of the bridge's config.json.
LICENSE                    The license of the bridge.
THIRD-PARTY-LICENSES.html  The licenses of the libraries linked into the executable.
README.txt                 This file.

Install
-------
Use the install command of the executable; the plugin documentation describes it.
The executable does not need a separate runtime to be installed.

Release candidates (2.0.0-rc.*)
-------------------------------
A release candidate is for trying the bridge with UAIP 1.3.x, next to the Python bridge.
  - Always pass --dest with a new folder when you install it. Without it the Python bridge's
    folder is used and its files are cleaned up:

        .\uaip-mcp-bridge.exe install --project "<your .uproject>" --dest "<project>\Plugins\UAIPMCPBridgeRust" --dry-run

    Check the plan, then run the same command without --dry-run.
  - To go back, point your AI client at the Python bridge again and restart the client.
  - UAIP 1.3.x does not ship the usage guides, so uaip_read_guide only tells the AI to go on
    without them. Keep the guide files you have.
  - The bridge's own responses already have the shape of UAIP 2.0.0 (the values are only in
    Result, not in Data).
  - UAIP 2.0.0 refuses release candidates. Install the official 2.0.0 bridge together with it.

Verify the download
-------------------
The sha256 of this archive is published on the release page, next to the archive.
The archive also carries a GitHub artifact attestation that ties it to the workflow run
that built it. With the GitHub CLI:

    gh attestation verify <archive>.zip --repo Naotsun19B/UnrealAIIntegrationPlatform-MCPBridge

The executable is not code-signed.

Windows Smart App Control
-------------------------
Because the executable is not signed, Smart App Control may block it. Smart App Control
cannot be turned off for one file: it is either on or off for the whole PC. If it blocks
the bridge you have two options:
  - Build the executable yourself from the tagged source with `cargo build --release --locked`
    and use that copy (a file you built is not marked as downloaded).
  - Turn Smart App Control off in Windows Security > App & browser control > Smart App
    Control settings. Turning it off cannot be undone without reinstalling Windows, so
    decide this yourself.

Mark of the Web
---------------
A file downloaded in a browser carries a "downloaded from the internet" mark. Extracting
the archive passes the mark on to the executable, and SmartScreen may ask for confirmation.
After verifying the sha256 and the attestation, open the file properties of the zip and
choose Unblock before extracting, or run `Unblock-File` on the executable.

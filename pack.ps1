# Builds the server and puts it into the Unity package, ready to be committed
# and tagged as a new version. Does not touch git.
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot
$package = 'unity/com.csunitymcp.testbridge'
$version = (Get-Content "$package/package.json" -Raw | ConvertFrom-Json).version
$cargo = [regex]::Match((Get-Content Cargo.toml -Raw), '(?m)^version = "([^"]+)"').Groups[1].Value
if ($version -ne $cargo) { throw "Versions differ: package.json has $version, Cargo.toml has $cargo" }
# Keep folder names of this computer out of the program.
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { "$env:USERPROFILE\.cargo" }
$env:CARGO_ENCODED_RUSTFLAGS = @("--remap-path-prefix=$cargoHome=cargo", "--remap-path-prefix=$PSScriptRoot=csunitymcp", '-Clink-arg=/PDBALTPATH:csunitymcp.pdb') -join [char]0x1f
cargo build --release
if ($LASTEXITCODE -ne 0) { throw 'Build failed' }
New-Item -ItemType Directory -Force "$package/Server~" | Out-Null
Copy-Item target/release/csunitymcp.exe "$package/Server~/csunitymcp.exe" -Force
Write-Output "Packed version $version. To publish it: commit, tag v$version, push both."

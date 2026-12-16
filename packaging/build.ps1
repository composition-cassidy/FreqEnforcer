# Builds the portable exe and the setup into release\. Needs Rust, a C++ compiler, Python and Inno Setup 6.
$ErrorActionPreference = "Stop"
Set-Location "$PSScriptRoot\.."
$version = (Select-String Cargo.toml -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
New-Item -ItemType Directory -Force release | Out-Null
cargo build --release --locked
if ($LASTEXITCODE) { throw "cargo build failed" }
python packaging\licenses.py release\LICENSES.txt
if ($LASTEXITCODE) { throw "licenses.py failed" }
Copy-Item target\release\freqenforcer.exe "release\FreqEnforcer-$version-portable.exe"
& "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe" /Qp "/DVersion=$version" packaging\setup.iss
if ($LASTEXITCODE) { throw "Inno Setup failed" }
Get-ChildItem release | Select-Object Name, Length

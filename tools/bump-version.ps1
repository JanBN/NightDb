# Raises the workspace version in Cargo.toml. Called by build.bat.
param([string]$Part = 'patch')
$ErrorActionPreference = 'Stop'

$path = Join-Path (Split-Path $PSScriptRoot) 'Cargo.toml'
$text = [IO.File]::ReadAllText($path)
$match = [regex]::Match($text, '(?m)^version = "(\d+)\.(\d+)\.(\d+)"')
if (-not $match.Success) { throw 'No version = "x.y.z" line in Cargo.toml.' }

[int]$major, [int]$minor, [int]$patch = $match.Groups[1..3].Value
switch ($Part) {
    'major' { $major++; $minor = 0; $patch = 0 }
    'minor' { $minor++; $patch = 0 }
    'patch' { $patch++ }
    'nobump' { }
    default { throw "Unknown argument '$Part'. Use patch, minor, major or nobump." }
}

$version = "$major.$minor.$patch"
$text = $text.Remove($match.Index, $match.Length).Insert($match.Index, "version = `"$version`"")
[IO.File]::WriteAllText($path, $text)
Write-Host "Version $version"

# Desktop demo scenes

`hikes.png` and `camera.png` are 1900 × 1000 frames from the desktop renderer. The fixture uses an isolated temporary database. Names, conversations and presence are fictional. The images come from [Pexels](https://www.pexels.com/license/).

To reproduce the scenes from the repository root in PowerShell:

```powershell
New-Item -ItemType Directory -Force target/demo | Out-Null
$env:DEMO_IMAGES = (Resolve-Path target/demo).Path
$env:BENCH_PNG = (Resolve-Path docs/screenshots).Path
foreach ($id in 1366919,774909,220453,415829,2379004,1239291,1681010,1181686,91227,614810,733872) {
    $url = "https://images.pexels.com/photos/$id/pexels-photo-$id.jpeg?auto=compress&cs=tinysrgb&w=192&h=192&fit=crop"
    Invoke-WebRequest $url -OutFile "$env:DEMO_IMAGES/$id.jpg"
}
cargo test --locked --lib readme_demo -- --ignored
```

Only the rendered frames belong in this directory. The downloaded portraits stay under `target/`.

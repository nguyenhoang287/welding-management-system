> **Lịch sử:** tài liệu này mô tả giai đoạn còn C#/.NET. Từ 01/12/2026 repo là Rust-only; xem `docs/dotnet-removed.md`.

# .NET golden baseline

These files were captured from the .NET server before its removal. They are
transition evidence, not executable fixtures.

Captured on 2026-11-29 from `http://127.0.0.1:5232` with
`ASPNETCORE_ENVIRONMENT=Development`. The server was started hidden from
`src/WMS.Server` with `dotnet run --no-launch-profile --urls http://127.0.0.1:5232`.

Contents:

- `healthz.json`, `readyz.json` — anonymous liveness/readiness.
- `openapi.json` — the complete operation catalogue the .NET server published.
- `me-anonymous.json`, `projects-anonymous.json` — the one error envelope an
  unauthenticated caller must receive from protected routes.

No authenticated response was captured because this machine has no
`WMS_PASSWORD` and the migration must not create a known-password test account.
When an authorized account is available, regenerate authenticated golden files
with an explicit script that reads the password from `WMS_PASSWORD` and never
records it.

Regenerate the anonymous files with:

```powershell
$env:ASPNETCORE_ENVIRONMENT='Development'
dotnet run --project src/WMS.Server/WMS.Server.csproj -c Release --no-launch-profile --urls http://127.0.0.1:5232
```

Do not store credentials or raw production data in this folder. Checksums are in
`SHA256SUMS.txt`.

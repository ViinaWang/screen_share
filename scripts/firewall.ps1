# Allows viewers on the LAN to reach the sharer: TCP (viewer page + signaling) and UDP (media).
# Run from an elevated PowerShell:  powershell -ExecutionPolicy Bypass -File scripts\firewall.ps1 [-Port 7800] [-Remove]
param([int]$Port = 7800, [switch]$Remove)
$ErrorActionPreference = 'Stop'
$names = "screen-share TCP $Port", "screen-share UDP $Port"
Get-NetFirewallRule -DisplayName $names -ErrorAction SilentlyContinue | Remove-NetFirewallRule
if ($Remove) { Write-Host "Removed rules for port $Port"; return }
New-NetFirewallRule -DisplayName $names[0] -Direction Inbound -Protocol TCP -LocalPort $Port -Action Allow -Profile Private,Domain | Out-Null
New-NetFirewallRule -DisplayName $names[1] -Direction Inbound -Protocol UDP -LocalPort $Port -Action Allow -Profile Private,Domain | Out-Null
Write-Host "Inbound TCP+UDP $Port allowed on Private/Domain networks." -ForegroundColor Green
Write-Host "If your LAN is classified as 'Public', change it to Private (Settings > Network) or add -Profile Any."

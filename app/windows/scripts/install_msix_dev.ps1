# 开发自用：生成自签名证书并安装 MSIX（需要 Windows SDK 的 makeappx/signtool）。
# 用法（管理员 PowerShell）：.\install_msix_dev.ps1 -PackageDir .\build\windows\x64\runner\Release
param(
  [Parameter(Mandatory = $true)][string]$PackageDir,
  [string]$Manifest = "$PSScriptRoot\..\msix\AppxManifest.xml",
  [string]$Output = "$PSScriptRoot\..\msix\LanPulse.msix"
)

$ErrorActionPreference = 'Stop'
$cert = New-SelfSignedCertificate -Type Custom -Subject "CN=LanPulse Dev" `
  -KeyUsage DigitalSignature -FriendlyName "LanPulse Dev" `
  -CertStoreLocation "Cert:\CurrentUser\My" `
  -TextExtension @("2.5.29.37={text}1.3.6.1.5.5.7.3.3", "2.5.29.19={text}")
$pwd = ConvertTo-SecureString -String "lanpulse" -Force -AsPlainText
Export-PfxCertificate -Cert $cert -FilePath "$env:TEMP\lanpulse-dev.pfx" -Password $pwd | Out-Null

makeappx pack /d $PackageDir /p $Output /o
signtool sign /fd SHA256 /a /f "$env:TEMP\lanpulse-dev.pfx" /p "lanpulse" $Output
Import-Certificate -FilePath "$env:TEMP\lanpulse-dev.cer" -CertStoreLocation "Cert:\LocalMachine\TrustedPeople" -ErrorAction SilentlyContinue | Out-Null
Add-AppxPackage -Path $Output
Write-Host "已安装 LanPulse MSIX（开发证书）"

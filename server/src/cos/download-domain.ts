/**
 * 把 COS 预签名下载 URL 的域名替换为自定义 CDN 域名。
 *
 * 签名（q-sign-algorithm/q-signature 等）按 COS 源站 Host 生成；只要 CDN 回源
 * Host 配置为 COS 源站域名，并开启“全部参数回源”，替换域名后的 URL 仍能通过
 * COS 私有桶的签名校验。路径与查询串必须原样保留。
 */
export function applyDownloadDomain(url: string, downloadDomain: string): string {
  if (!downloadDomain) return url;
  const source = new URL(url);
  const base = new URL(downloadDomain);
  const prefix = base.pathname.replace(/\/+$/, '');
  return `${base.origin}${prefix}${source.pathname}${source.search}`;
}

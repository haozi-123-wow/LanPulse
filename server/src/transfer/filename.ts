/** 文件名清洗：剥离路径分隔符、`..` 与控制字符，按 UTF-8 字节截断到 120 */
export function safeFileName(raw: string): string {
  let name = raw.normalize('NFC');
  name = name.replaceAll('\\', '/');
  name = name.slice(name.lastIndexOf('/') + 1);
  name = name.replace(/[\u0000-\u001f\u007f]/g, '');
  name = name.replaceAll('..', '');
  name = name.replace(/^[.\s]+/, '').trim();
  if (!name) return 'file';
  const bytes = Buffer.from(name, 'utf8');
  if (bytes.length <= 120) return name;
  let cut = 120;
  // 避免截断到多字节字符中间
  while (cut > 0 && ((bytes[cut] ?? 0) & 0xc0) === 0x80) cut -= 1;
  return bytes.subarray(0, cut).toString('utf8') || 'file';
}

export function isSha256Hex(value: unknown): value is string {
  return typeof value === 'string' && /^[0-9a-f]{64}$/.test(value);
}

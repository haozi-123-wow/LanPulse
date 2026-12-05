import { readdir, readFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import mysql from 'mysql2/promise';
import { loadConfig } from '../src/config.js';

const here = path.dirname(fileURLToPath(import.meta.url));
const sqlDir = path.resolve(here, '../sql');

async function main(): Promise<void> {
  const config = loadConfig();
  const files = (await readdir(sqlDir)).filter((name) => name.endsWith('.sql')).sort();

  // 建库前 database 可能尚不存在，因此连接时不指定 database
  const conn = await mysql.createConnection({
    host: config.mysql.host,
    port: config.mysql.port,
    user: config.mysql.user,
    password: config.mysql.password,
    multipleStatements: true,
    charset: 'utf8mb4_unicode_ci',
  });

  try {
    // 允许通过 MYSQL_DATABASE 覆盖库名：替换脚本中固定的 `lanpulse`
    const dbName = config.mysql.database.replace(/`/g, '``');
    for (const file of files) {
      const template = await readFile(path.join(sqlDir, file), 'utf8');
      const sql = template.split('`lanpulse`').join(`\`${dbName}\``);
      try {
        await conn.query(sql);
        console.log(`[migrate] 已对库 \`${config.mysql.database}\` 执行 ${file}`);
      } catch (err) {
        // 002 及之后的增量脚本重复执行时会命中已存在的列/索引，视为已迁移。
        const code = (err as { code?: string });
        if (code.code === 'ER_DUP_FIELDNAME' || code.code === 'ER_DUP_KEYNAME') {
          console.log(`[migrate] ${file} 已应用过，跳过`);
          continue;
        }
        throw err;
      }
    }
  } finally {
    await conn.end();
  }
}

main().catch((err) => {
  console.error('[migrate] 失败:', err);
  process.exitCode = 1;
});

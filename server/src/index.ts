import { buildApp } from './app.js';
import { loadConfig } from './config.js';
import { assertSchema } from './db/schema.js';

async function main(): Promise<void> {
  const config = loadConfig();
  const app = await buildApp({ config });

  try {
    await assertSchema(app.db);
  } catch (err) {
    app.log.error({ err }, '数据库启动自检失败');
    await app.close().catch(() => undefined);
    process.exitCode = 1;
    return;
  }

  const shutdown = async (signal: string): Promise<void> => {
    app.log.info({ signal }, '收到退出信号，正在优雅关闭');
    try {
      await app.close();
      process.exit(0);
    } catch (err) {
      app.log.error({ err }, '优雅关闭失败');
      process.exit(1);
    }
  };
  process.once('SIGINT', () => void shutdown('SIGINT'));
  process.once('SIGTERM', () => void shutdown('SIGTERM'));

  await app.listen({ host: config.host, port: config.port });
  app.log.info(
    { host: config.host, port: config.port, group: config.defaultGroupId },
    'LanPulse server 已启动',
  );
}

main().catch((err) => {
  console.error('[server] 启动失败:', err);
  process.exitCode = 1;
});

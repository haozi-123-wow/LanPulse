import type { FastifyPluginAsync } from 'fastify';
import { ApiError } from '../errors.js';
import { MockCosProvider } from '../cos/mock.js';

/** 仅 Mock 模式注册：承接客户端对“预签名 URL”的真实 PUT/GET（含 Range） */
export const mockCosRoutes: FastifyPluginAsync<{ provider: MockCosProvider }> = async (
  app,
  options,
) => {
  app.put('/mock-cos/:token', async (req, reply) => {
    const { token } = req.params as { token: string };
    const body = Buffer.isBuffer(req.body) ? req.body : Buffer.alloc(0);
    const result = options.provider.handle(token, 'PUT', body);
    for (const [key, value] of Object.entries(result.headers)) reply.header(key, value);
    return reply.code(result.status).send(result.body);
  });

  app.get('/mock-cos/:token', async (req, reply) => {
    const { token } = req.params as { token: string };
    const range = req.headers.range;
    try {
      const result = options.provider.handle(token, 'GET', Buffer.alloc(0), range);
      for (const [key, value] of Object.entries(result.headers)) reply.header(key, value);
      return reply.code(result.status).send(result.body);
    } catch (err) {
      if (err instanceof ApiError) throw err;
      throw new ApiError('COS_ERROR', 'Mock 下载失败');
    }
  });
};

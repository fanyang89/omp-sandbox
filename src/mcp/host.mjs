// Embedded in the launcher. Only the host OMP process loads this extension.
// Keep OMP's own stdio/HTTP transport, OAuth renewal and session management.
import { createServer } from 'node:net';
import { createInterface } from 'node:readline';
import { MCPManager, callTool, listTools } from '@oh-my-pi/pi-coding-agent/mcp';

export default function register(pi) {
  pi.on('session_start', () => {
    const manager = MCPManager.instance();
    const server = createServer(socket => {
      socket.on('error', () => socket.destroy());
      createInterface({ input: socket }).once('line', async line => {
        try {
          const { server, name, args } = JSON.parse(line);
          if (!manager.getConnection(server)) await manager.waitForPendingConnections();
          const connection = manager.getConnection(server);
          if (!connection) throw new Error('unavailable');
          const result = name === undefined
            ? await listTools(connection)
            : await callTool(connection, name, args, { signal: AbortSignal.timeout(55000) });
          socket.end(JSON.stringify({ result }) + '\n');
        } catch {
          // Do not expose transport errors, HTTP headers or process diagnostics.
          socket.end('{}\n');
        }
      });
    });
    server.listen(process.env.OMP_SANDBOX_HOST_SOCKET, () => {
      process.stdout.write('omp-sandbox:mcp-ready\n');
    });
    pi.on('session_shutdown', () => { server.close(); });
  });
}

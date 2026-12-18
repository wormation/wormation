import { fileURLToPath, URL } from 'node:url'

import tailwindcss from '@tailwindcss/vite'
import vue from '@vitejs/plugin-vue'
import { configDefaults, defineConfig } from 'vitest/config'

// gRPC-Web calls go to /<package>.<Service>/<Method>; in dev they are
// proxied to the Rust server so no CORS setup is needed.
const apiTarget = process.env.WORMATION_API ?? 'http://localhost:8080'

export default defineConfig({
  plugins: [vue(), tailwindcss()],
  resolve: {
    alias: { '@': fileURLToPath(new URL('./src', import.meta.url)) },
  },
  server: {
    port: 5173,
    proxy: {
      '^/wormation\\.v1\\.AuthService/(GetSetupStatus|CreateFirstAdmin)$': { target: apiTarget, changeOrigin: false },
      '^/(wormation\\.v1|grpc\\.health\\.v1)\\.': { target: apiTarget, changeOrigin: true },
      '^/(webhook|webhook-test|hooks)/': { target: apiTarget, changeOrigin: true },
      '^/mcp($|/workflows/)': { target: apiTarget, changeOrigin: false },
      '^/(auth/oidc|oauth/|\\.well-known/)': { target: apiTarget, changeOrigin: true },
    },
  },
  test: {
    environment: 'jsdom',
    exclude: [...configDefaults.exclude, 'e2e/**'],
  },
})

import { readFileSync } from "node:fs";
import { defineConfig, type Plugin } from "vite";
import babel from "@rolldown/plugin-babel";
import react, { reactCompilerPreset } from "@vitejs/plugin-react";
import { constants as zlibConstants } from "node:zlib";
import { compression, defineAlgorithm } from "vite-plugin-compression2";
import {
  PERSISTENT_STORAGE_KEY,
  SESSION_STORAGE_KEY,
} from "./lib/utils/auth-session-persistence.ts";

const DEV_PROXY_TARGET =
  process.env.SCRYER_DEV_PROXY_TARGET?.trim() || "http://127.0.0.1:8080";
const DEV_WATCH_USE_POLLING =
  process.env.SCRYER_VITE_USE_POLLING?.trim() === "true";
const DEV_WATCH_POLL_INTERVAL = Number.parseInt(
  process.env.SCRYER_VITE_POLL_INTERVAL_MS?.trim() || "250",
  10,
);

// Without a token the first query needs the web client proof, so index.html
// asks for it, see lib/authless-web-client.ts.
const PRELOAD_PROOF = `<script>
      (function () {
        try {
          if (sessionStorage.getItem("${SESSION_STORAGE_KEY}") || localStorage.getItem("${PERSISTENT_STORAGE_KEY}")) return;
        } catch (e) { return; }
        var proof = fetch("./authless-client", { cache: "no-store", headers: { accept: "application/json" } });
        proof.catch(function () {});
        window.__SCRYER_AUTHLESS_CLIENT__ = proof;
      })();
    </script>
    `;

/**
 * Asks for the shell and the locale from index.html. The entry script imports
 * both anyway, but only once it has arrived, one round trip later.
 */
function preloadShell(): Plugin {
  return {
    name: "scryer-preload-shell",
    apply: "build",
    transformIndexHtml: {
      order: "post",
      handler(html, { bundle }) {
        const chunks = Object.values(bundle ?? {}).filter(
          (output) => output.type === "chunk",
        );
        const chunkOf = (module: string) => {
          const chunk = chunks.find((each) =>
            each.facadeModuleId?.endsWith(module),
          );
          if (!chunk) throw new Error(`No chunk to preload for ${module}`);
          return chunk;
        };
        const closure = (fileName: string, seen: Set<string>) => {
          if (seen.has(fileName)) return seen;
          seen.add(fileName);
          for (const chunk of chunks) {
            if (chunk.fileName !== fileName) continue;
            for (const imported of chunk.imports) closure(imported, seen);
          }
          return seen;
        };
        const entry = chunks.find((chunk) => chunk.isEntry)!;
        const startup = closure(entry.fileName, new Set());
        const shell = closure(
          chunkOf("components/root/root-page-shell.tsx").fileName,
          new Set(),
        );

        const i18n = readFileSync(
          new URL("./lib/i18n/index.ts", import.meta.url),
          "utf8",
        );
        const files: Record<string, string> = {};
        for (const [, code, file] of i18n.matchAll(
          /\["([\w-]+)", \(\) => import\("\.\/locales\/(\w+)\.ts"\)\]/g,
        )) {
          files[code] = `./${chunkOf(`/locales/${file}.ts`).fileName}`;
          // navigator.language says "en-US" where the app says "eng".
          files[file.slice(0, 2)] ??= files[code];
        }
        if (!files.eng) throw new Error("No locale to preload in lib/i18n");
        const complete = /COMPLETE_LOCALES = new Set<LocaleCode>\((\[.*?\])\)/;
        const completeCodes = JSON.parse(complete.exec(i18n)![1]) as string[];
        const completeFiles = completeCodes.map((code) => files[code]);

        // The order of readStoredLanguageCode. A wrong guess only costs a
        // fetch: the app picks the language itself.
        const preloadLocale = `
      (function () {
        var files = ${JSON.stringify(files)};
        var read = function (area, key) {
          try { return window[area].getItem("scryer.ui.language" + key); } catch (e) { return null; }
        };
        var code = new URLSearchParams(location.search).get("lang") ||
          read("sessionStorage", ".url") || read("localStorage", ".profile") ||
          read("localStorage", ".choice") || read("sessionStorage", "") ||
          navigator.language || "";
        var file = files[code] || files[code.slice(0, 2).toLowerCase()] || files.eng;
        var wanted = ${JSON.stringify(completeFiles)}.indexOf(file) < 0 ? [file, files.eng] : [file];
        wanted.forEach(function (href) {
          var link = document.createElement("link");
          link.rel = "modulepreload";
          link.crossOrigin = "";
          link.href = href;
          document.head.appendChild(link);
        });
      })();
    `;

        // The locale script goes last, so it runs once the stylesheet is in:
        // ahead of it, the locale would take the line from the first paint's
        // files. The proof is 300 bytes and goes first, below the <base> that
        // the server puts at the top.
        if (!html.includes("<title>"))
          throw new Error("No <title> to go before");
        const tags = [
          ...[...shell]
            .filter((file) => !startup.has(file))
            .map((file) => ({
              tag: "link",
              attrs: {
                rel: "modulepreload",
                crossorigin: true,
                href: `./${file}`,
              },
              injectTo: "head" as const,
            })),
          { tag: "script", children: preloadLocale, injectTo: "head" as const },
        ];
        return {
          html: html.replace("<title>", `${PRELOAD_PROOF}<title>`),
          tags,
        };
      },
    },
  };
}

export default defineConfig(({ command, mode }) => ({
  base: command === "serve" ? "/" : "./",
  plugins: [
    react(),
    preloadShell(),
    ...(mode === "production"
      ? [babel({ presets: [reactCompilerPreset()] })]
      : []),
    compression({
      include: /\.(js|css|svg|webmanifest|json)$/i,
      exclude: /service-worker\.js$/,
      algorithms: [
        defineAlgorithm("brotliCompress", {
          params: {
            [zlibConstants.BROTLI_PARAM_QUALITY]: 11,
          },
        }),
      ],
      skipIfLargerOrEqual: false,
    }),
  ],
  resolve: {
    alias: {
      "@": import.meta.dirname,
    },
  },
  // This dependency is first reached through lazy media routes. Prebundle it at
  // startup so Vite does not replace its optimized URL while a route is loading.
  optimizeDeps: {
    include: [
      "@tanstack/react-virtual",
      // Worker-only imports are not discovered through the excluded setup module.
      // Prebundle their CommonJS dependencies before the GraphQL worker starts.
      "graphql-language-service",
      "picomatch-browser",
    ],
    // Worker query imports need Vite's worker transform, not dependency prebundling.
    exclude: ["graphiql/setup-workers/vite"],
  },
  envPrefix: "SCRYER_",
  build: {
    target: "es2022",
    outDir: "dist",
    manifest: true,
    sourcemap: false,
  },
  server: {
    port: 3000,
    host: "0.0.0.0",
    watch: DEV_WATCH_USE_POLLING
      ? {
          usePolling: true,
          interval: Number.isFinite(DEV_WATCH_POLL_INTERVAL)
            ? DEV_WATCH_POLL_INTERVAL
            : 250,
        }
      : undefined,
    proxy: {
      "/graphql": {
        target: DEV_PROXY_TARGET,
        changeOrigin: true,
        ws: true,
      },
      "/authless-client": {
        target: DEV_PROXY_TARGET,
        changeOrigin: true,
      },
      "/.well-known/oauth-authorization-server": {
        target: DEV_PROXY_TARGET,
        changeOrigin: false,
      },
      "/oauth/authorize/decision": {
        target: DEV_PROXY_TARGET,
        changeOrigin: true,
      },
      "/oauth/token": {
        target: DEV_PROXY_TARGET,
        changeOrigin: true,
      },
      "/oauth/revoke": {
        target: DEV_PROXY_TARGET,
        changeOrigin: true,
      },
      "/health": {
        target: DEV_PROXY_TARGET,
        changeOrigin: true,
      },
      "/admin": {
        target: DEV_PROXY_TARGET,
        changeOrigin: true,
      },
      "/backups": {
        target: DEV_PROXY_TARGET,
        changeOrigin: true,
      },
      "/api": {
        target: DEV_PROXY_TARGET,
        changeOrigin: true,
      },
      "/images": {
        target: DEV_PROXY_TARGET,
        changeOrigin: true,
      },
    },
  },
}));

import { i18n } from "@lingui/core";
import { I18nProvider } from "@lingui/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createRouter, RouterProvider } from "@tanstack/react-router";
import { Direction } from "radix-ui";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { ApiRequestError } from "@/api/client";
import { NotFound } from "@/components/not-found";
import { initLocale, localeDirection, useLocale } from "@/lib/locale";
import { routeTree } from "./routeTree.gen";
import "./styles.css";

const queryClient = new QueryClient({
  defaultOptions: {
    queries: {
      staleTime: 30_000,
      // Client errors (401, 403, 404, …) won't fix themselves on a retry.
      retry: (failureCount, error) =>
        !(error instanceof ApiRequestError && error.status < 500) && failureCount < 2,
    },
  },
});

const router = createRouter({
  routeTree,
  context: { queryClient },
  defaultPreload: "intent",
  defaultPreloadStaleTime: 0,
  scrollRestoration: true,
  defaultNotFoundComponent: NotFound,
});

declare module "@tanstack/react-router" {
  interface Register {
    router: typeof router;
  }
}

/** `t` reads the language when it runs, so a new language renders everything anew. */
function App() {
  const { locale } = useLocale();
  return (
    <Direction.Provider dir={localeDirection(locale)}>
      <RouterProvider key={locale} router={router} />
    </Direction.Provider>
  );
}

const root = document.getElementById("root");
if (!root) throw new Error("Missing #root element");

// The catalog loads before the first render, so nothing flashes in the wrong language.
await initLocale();

createRoot(root).render(
  <StrictMode>
    <I18nProvider i18n={i18n}>
      <QueryClientProvider client={queryClient}>
        <App />
      </QueryClientProvider>
    </I18nProvider>
  </StrictMode>,
);

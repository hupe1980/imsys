import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import { FeedbackProvider } from "./feedback";
import { SessionProvider } from "./session";
import "./styles.css";

// The desk shows what gwad answered and says so when it could not: no silent
// retries, and no refetch behind the dispatcher's back except a live receipt.
const client = new QueryClient({
  defaultOptions: {
    queries: { retry: false, refetchOnWindowFocus: false, refetchOnReconnect: false },
    mutations: { retry: false },
  },
});

const root = document.getElementById("root");
if (root)
  createRoot(root).render(
    <StrictMode>
      <QueryClientProvider client={client}>
        <FeedbackProvider>
          <SessionProvider fallback={<p className="p-8 text-muted">Connecting…</p>}>
            <App />
          </SessionProvider>
        </FeedbackProvider>
      </QueryClientProvider>
    </StrictMode>,
  );

// Who is at the desk and how they sign in. The credential and drafts live in
// this tab's session storage only, and leave it with the session (SR-004).
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  createContext,
  type ReactNode,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  api,
  configure,
  credential,
  DeskError,
  data,
  forget,
  type Schemas,
  type SignIn,
  setCsrf,
} from "./api/client";

export interface Session {
  mode: SignIn;
  /** The signed-in employee, or null on the sign-in screen. */
  user: Schemas["Session"] | null;
  /** Why the desk returned to sign-in. */
  message: string;
  /** The session could not be read for another reason than sign-in. */
  error: Error | null;
  signIn: (credential: string) => void;
  signOut: () => Promise<void>;
}

const Context = createContext<Session | null>(null);

export function useSession(): Session {
  const value = useContext(Context);
  if (!value) throw Error("useSession outside SessionProvider");
  return value;
}

/** The signed-in employee; views render only inside a session. */
export function useUser(): Schemas["Session"] {
  const user = useSession().user;
  if (!user) throw Error("useUser without a session");
  return user;
}

async function deskMode(): Promise<SignIn> {
  const response = await fetch("/desk.json", { cache: "no-store" });
  if (!response.ok)
    throw new DeskError("The desk is unreachable. Refresh to retry.", response.status);
  const { sign_in } = (await response.json()) as { sign_in: SignIn };
  return sign_in;
}

/** `#access=KEY` from `gwad grant` signs this tab in and leaves the address bar. */
function acceptAccessLink(mode: SignIn) {
  const key = new URLSearchParams(window.location.hash.slice(1)).get("access");
  if (!key) return;
  if (mode === "credential") {
    forget();
    credential.set(key);
  }
  history.replaceState(null, "", window.location.pathname);
}

export function SessionProvider({
  children,
  fallback,
}: {
  children: ReactNode;
  fallback: ReactNode;
}) {
  const client = useQueryClient();
  const [mode, setMode] = useState<SignIn | null>(null);
  const [signedOut, setSignedOut] = useState<string | null>(null);
  const signedIn = useRef(false);

  const end = useCallback(
    (message: string) => {
      forget();
      client.clear();
      signedIn.current = false;
      setSignedOut(message);
    },
    [client],
  );

  useEffect(() => {
    let live = true;
    deskMode()
      .then((found) => {
        if (!live) return;
        configure({
          mode: found,
          onUnauthorized: () => {
            if (!signedIn.current) return end("");
            end(
              found === "organization"
                ? "Your desk session ended. Sign in to continue."
                : "Your credential is invalid, expired or revoked.",
            );
          },
        });
        acceptAccessLink(found);
        if (found === "credential" && !credential.get()) setSignedOut("");
        setMode(found);
      })
      .catch(() => live && setMode(null));
    return () => {
      live = false;
    };
  }, [end]);

  useEffect(() => {
    const onHash = () => {
      if (!mode || !new URLSearchParams(window.location.hash.slice(1)).has("access")) return;
      acceptAccessLink(mode);
      client.clear();
      if (mode === "credential") setSignedOut(null);
    };
    window.addEventListener("hashchange", onHash);
    // A page restored from the back-forward cache may show a session that ended.
    const onShow = (event: PageTransitionEvent) => event.persisted && client.invalidateQueries();
    window.addEventListener("pageshow", onShow);
    return () => {
      window.removeEventListener("hashchange", onHash);
      window.removeEventListener("pageshow", onShow);
    };
  }, [mode, client]);

  const session = useQuery({
    queryKey: ["session"],
    queryFn: () => data(api.GET("/session")),
    enabled: mode !== null && signedOut === null,
    retry: false,
  });

  useEffect(() => {
    if (session.data) {
      signedIn.current = true;
      setCsrf(session.data.csrf);
    }
  }, [session.data]);

  const signIn = useCallback(
    (value: string) => {
      forget();
      client.clear();
      credential.set(value.trim());
      setSignedOut(null);
    },
    [client],
  );

  const signOut = useCallback(async () => {
    if (mode === "organization") {
      const token = session.data?.csrf ?? "";
      const response = await fetch("/auth/logout", {
        method: "POST",
        cache: "no-store",
        headers: { "X-CSRF-Token": token },
      });
      if (!response.ok && response.status !== 401)
        throw Error("Sign-out could not be confirmed. Please try again.");
      history.replaceState(null, "", "/");
    }
    end("");
  }, [mode, session.data, end]);

  const value = useMemo<Session | null>(
    () =>
      mode === null
        ? null
        : {
            mode,
            user: signedOut === null ? (session.data ?? null) : null,
            message: signedOut ?? "",
            error: signedOut === null ? session.error : null,
            signIn,
            signOut,
          },
    [mode, signedOut, session.data, session.error, signIn, signOut],
  );

  if (!value || (signedOut === null && !session.data && !session.isError)) return fallback;
  return <Context value={value}>{children}</Context>;
}

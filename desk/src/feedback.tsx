// The view's alert (an error in words) and the polite notice after an action.
import {
  createContext,
  type ReactNode,
  useCallback,
  useContext,
  useMemo,
  useRef,
  useState,
} from "react";

interface Feedback {
  alert: string;
  notice: string;
  warn: (error: unknown) => void;
  clear: () => void;
  announce: (text: string) => void;
}

const Context = createContext<Feedback | null>(null);

export function FeedbackProvider({ children }: { children: ReactNode }) {
  const [alert, setAlert] = useState("");
  const [notice, setNotice] = useState("");
  const timer = useRef<ReturnType<typeof setTimeout>>(undefined);
  const warn = useCallback(
    (error: unknown) => setAlert(error instanceof Error ? error.message : String(error)),
    [],
  );
  const clear = useCallback(() => setAlert(""), []);
  const announce = useCallback((text: string) => {
    clearTimeout(timer.current);
    setNotice(text);
    timer.current = setTimeout(() => setNotice(""), 4500);
  }, []);
  const value = useMemo(
    () => ({ alert, notice, warn, clear, announce }),
    [alert, notice, warn, clear, announce],
  );
  return <Context value={value}>{children}</Context>;
}

export function useFeedback(): Feedback {
  const value = useContext(Context);
  if (!value) throw Error("useFeedback outside FeedbackProvider");
  return value;
}

/** Run an action once at a time; its error becomes the view's alert. */
export function useAction() {
  const { warn, clear } = useFeedback();
  const [pending, setPending] = useState(false);
  const busy = useRef(false);
  const run = useCallback(
    async (action: () => Promise<void> | void) => {
      if (busy.current) return;
      busy.current = true;
      setPending(true);
      clear();
      try {
        await action();
      } catch (error) {
        warn(error);
      } finally {
        busy.current = false;
        setPending(false);
      }
    },
    [warn, clear],
  );
  return { run, pending };
}

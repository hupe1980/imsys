import { useEffect } from "react";
import { DeskError } from "../api/client";
import { useFeedback } from "../feedback";

/** A view whose data could not be read: the reason, and the way back. */
export function Unavailable({ error, page }: { error: unknown; page: string }) {
  const { warn } = useFeedback();
  useEffect(() => warn(error), [error, warn]);
  const status = error instanceof DeskError ? error.status : 0;
  const inventory = page === "routes" || page.startsWith("gateway/");
  let hint = "Check the service connection and refresh.";
  if (inventory && status === 400) hint = "Start a new search from the gateway directory.";
  if (inventory && status === 404) hint = "Return to the directory to see your assigned gateways.";
  return (
    <div>
      <h1 className="text-4xl font-semibold">View unavailable</h1>
      <p className="mt-2 text-muted">{hint}</p>
      {inventory ? (
        <p className="mt-4">
          <a href="#routes">Restart gateway search</a>
        </p>
      ) : null}
    </div>
  );
}

export function Loading() {
  return <p className="text-muted">Loading…</p>;
}

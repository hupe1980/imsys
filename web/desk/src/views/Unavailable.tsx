import { useQueryClient } from "@tanstack/react-query";
import { useEffect } from "react";
import { DeskError } from "../api/client";
import { useFeedback } from "../feedback";
import { Actions, Button, Title } from "../ui";
import { t } from "../words";

/** A view whose data could not be read: the reason (as the view's alert), and the way on. */
export function Unavailable({ error, page }: { error: unknown; page: string }) {
  const { warn, clear } = useFeedback();
  const client = useQueryClient();
  useEffect(() => warn(error), [error, warn]);
  const status = error instanceof DeskError ? error.status : 0;
  const inventory = page === "routes" || page.startsWith("gateway/");
  let hint = t.view.check;
  if (inventory && status === 400) hint = t.view.newSearch;
  if (inventory && status === 404) hint = t.view.toDirectory;
  return (
    <>
      <Title detail={hint}>{t.view.unavailable}</Title>
      {inventory ? <a href="#routes">{t.view.restart}</a> : null}
      {error instanceof DeskError ? (
        <Actions>
          <Button
            icon="renew"
            onPress={() => {
              clear();
              client.invalidateQueries();
            }}
          >
            {t.view.retry}
          </Button>
        </Actions>
      ) : null}
    </>
  );
}

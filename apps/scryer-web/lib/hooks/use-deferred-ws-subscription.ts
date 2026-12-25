import { useEffect, useMemo, useRef } from "react";

import { isWsConnected, wsClient } from "@/lib/graphql/ws-client";
import {
  createSharedSubscribe,
  type SharedSink,
} from "@/lib/graphql/shared-subscribe";

type WsSubscriptionRequest = Parameters<typeof wsClient.subscribe>[0];

const subscribeShared = createSharedSubscribe<WsSubscriptionRequest, unknown>(
  (request, sink) => wsClient.subscribe(request, sink),
);

type UseDeferredWsSubscriptionOptions<TResult> = {
  enabled?: boolean;
  request: WsSubscriptionRequest;
  requestKey?: string;
  /**
   * `joined` means a running stream was joined at once, in the commit that
   * enabled the subscription, so nothing happened unseen since then.
   */
  onStart?: (joined: boolean) => void;
  onNext: (result: TResult) => void;
  onError?: (error: unknown) => void;
  onComplete?: () => void;
  startDelayMs?: number;
  teardownDelayMs?: number;
  /**
   * Share one server subscription with every other caller of the same request
   * (see shared-subscribe.ts). Only for streams that send nothing on start.
   */
  shared?: boolean;
};

function buildRequestSignature({
  operationName,
  queryText,
  variables,
}: {
  operationName?: string | null;
  queryText: string;
  variables?: unknown;
}): string {
  return JSON.stringify({
    operationName: operationName ?? null,
    query: queryText,
    variables: variables ?? null,
  });
}

export function useDeferredWsSubscription<TResult>({
  enabled = true,
  request,
  requestKey,
  onStart,
  onNext,
  onError,
  onComplete,
  startDelayMs = 250,
  teardownDelayMs = 200,
  shared = false,
}: UseDeferredWsSubscriptionOptions<TResult>) {
  const onStartRef = useRef(onStart);
  const onNextRef = useRef(onNext);
  const onErrorRef = useRef(onError);
  const onCompleteRef = useRef(onComplete);
  const requestRef = useRef(request);
  const unsubscribeRef = useRef<(() => void) | null>(null);
  const teardownTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const activeRequestSignatureRef = useRef<string | null>(null);
  const requestOperation = request as {
    operationName?: string;
    query?: unknown;
    variables?: unknown;
  };
  const queryText =
    typeof requestOperation.query === "string"
      ? requestOperation.query
      : String(requestOperation.query ?? "");

  useEffect(() => {
    requestRef.current = request;
    onStartRef.current = onStart;
    onNextRef.current = onNext;
    onErrorRef.current = onError;
    onCompleteRef.current = onComplete;
  });

  const requestSignature = useMemo(() => {
    if (requestKey) {
      return requestKey;
    }

    return buildRequestSignature({
      operationName: requestOperation.operationName ?? null,
      queryText,
      variables: requestOperation.variables,
    });
  }, [
    requestKey,
    requestOperation.operationName,
    requestOperation.variables,
    queryText,
  ]);

  useEffect(() => {
    if (!enabled) {
      if (teardownTimerRef.current) {
        clearTimeout(teardownTimerRef.current);
        teardownTimerRef.current = null;
      }
      if (unsubscribeRef.current) {
        unsubscribeRef.current();
        unsubscribeRef.current = null;
      }
      activeRequestSignatureRef.current = null;
      return;
    }

    if (teardownTimerRef.current && unsubscribeRef.current) {
      if (activeRequestSignatureRef.current === requestSignature) {
        clearTimeout(teardownTimerRef.current);
        teardownTimerRef.current = null;
        return;
      }

      clearTimeout(teardownTimerRef.current);
      teardownTimerRef.current = null;
      unsubscribeRef.current();
      unsubscribeRef.current = null;
      activeRequestSignatureRef.current = null;
    }

    let startupTimer: ReturnType<typeof setTimeout> | null = null;
    let unsubscribe: (() => void) | null = null;

    const joined =
      shared && isWsConnected() && subscribeShared.isOpen(requestSignature);
    const startSubscription = () => {
      startupTimer = null;
      const sink: SharedSink<unknown> = {
        next(result) {
          onNextRef.current(result as TResult);
        },
        error(error) {
          onErrorRef.current?.(error);
        },
        complete() {
          if (unsubscribeRef.current === unsubscribe) {
            unsubscribeRef.current = null;
            activeRequestSignatureRef.current = null;
          }
          onCompleteRef.current?.();
        },
      };
      unsubscribe = shared
        ? subscribeShared(requestSignature, requestRef.current, sink)
        : wsClient.subscribe(requestRef.current, sink);

      unsubscribeRef.current = unsubscribe;
      activeRequestSignatureRef.current = requestSignature;
      onStartRef.current?.(joined);
    };

    if (startDelayMs > 0 && !joined) {
      startupTimer = setTimeout(startSubscription, startDelayMs);
    } else {
      startSubscription();
    }

    return () => {
      if (startupTimer) {
        clearTimeout(startupTimer);
        startupTimer = null;
      }
      if (!unsubscribe) {
        return;
      }
      teardownTimerRef.current = setTimeout(() => {
        teardownTimerRef.current = null;
        unsubscribe?.();
        if (unsubscribeRef.current === unsubscribe) {
          unsubscribeRef.current = null;
          activeRequestSignatureRef.current = null;
        }
      }, teardownDelayMs);
    };
  }, [enabled, requestSignature, shared, startDelayMs, teardownDelayMs]);
}

export function failure(status, code) {
  return Object.assign(new Error(`${status}: ${code}`), { status });
}

export async function request(path, method = "GET", headers = {}, body) {
  const response = await fetch(path, {
    method, body, cache: "no-store", mode: "same-origin", redirect: "error",
    headers: { "X-Azemu-Portal": "1", ...headers },
  });
  if (!response.ok) {
    throw failure(response.status, response.headers.get("x-ms-error-code") || response.statusText);
  }
  return response;
}

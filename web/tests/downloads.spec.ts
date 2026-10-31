import { expect, test } from "@playwright/test";

const core = "http://127.0.0.1:4174";
const delivery = "http://127.0.0.1:4177";
const headers = {
  Authorization: "Bearer fake-download-operator-key-0000000000000000000",
};

test("original files use NGINX ranges and reject expired, modified and symlink links", async ({
  request,
}) => {
  const issued = await request.post(`${core}/v1/tools/download_link`, {
    data: { item_id: 9901, source: "radarr" },
    headers,
  });

  expect(issued.status()).toBe(200);
  const link = (await issued.json()) as {
    url: string;
    filename: string;
    size_bytes: number;
    expires_at: string;
  };

  expect(link.filename).toBe("Movie Ä & test.mkv");
  expect(link.size_bytes).toBe(64);
  expect(link.url).not.toContain("/data/");
  const unverified = await request.get(
    link.url.replace("/downloads/", "/unverified/"),
  );

  expect(unverified.status()).toBe(200);
  expect(await unverified.body()).toHaveLength(0);
  const full = await request.get(link.url);

  expect(full.status()).toBe(200);
  expect(await full.text()).toBe("0123456789abcdef".repeat(4));
  expect(full.headers()["content-disposition"]).toContain(
    "filename*=UTF-8''Movie%20%C3%84%20%26%20test.mkv",
  );
  expect(full.headers()["cache-control"]).toContain("no-store");
  const head = await request.head(link.url);

  expect(head.status()).toBe(200);
  expect(head.headers()["content-length"]).toBe("64");
  const range = await request.get(link.url, {
    headers: { Range: "bytes=16-23" },
  });

  expect(range.status()).toBe(206);
  expect(range.headers()["content-range"]).toBe("bytes 16-23/64");
  expect(await range.text()).toBe("01234567");
  expect(
    (
      await request.get(
        `${delivery}/_arrpi_files/movies/Movie%20%C3%84%20%26%20test.mkv`,
      )
    ).status(),
  ).toBe(404);
  expect((await request.get(link.url + "x")).status()).toBe(401);
  expect((await request.get(link.url + "?path=/etc/passwd")).status()).toBe(
    400,
  );
  const escape = await request.post(`${core}/v1/tools/download_link`, {
    data: { item_id: 9902, source: "radarr" },
    headers,
  });

  expect(escape.status()).toBe(200);
  expect(
    (
      await request.get(((await escape.json()) as { url: string }).url)
    ).status(),
  ).toBe(403);
  const short = await request.post(`${core}/v1/tools/download_link`, {
    data: { expires_in_seconds: 1, item_id: 9901, source: "radarr" },
    headers,
  });
  const temporary = (await short.json()) as { url: string };

  await expect
    .poll(async () => (await request.get(temporary.url)).status(), {
      timeout: 3000,
    })
    .toBe(401);
});

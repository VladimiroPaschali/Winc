// Pull request rate limit: prevent automated PR spam by limiting how many pull requests a
// non-maintainer contributor may keep open at once or create within 24 hours.
//
// - At most MAX_OPEN_PRS open pull requests per author at the same time (checked on open and
//   reopen).
// - At most MAX_DAILY_PRS pull requests created per author in a rolling 24-hour window (checked on
//   open).
//
// Because GitHub Actions concurrency keeps only one pending run per author, each run sweeps all
// excess open pull requests by that author (keeping the earliest ones) so burst submissions cannot
// slip past the limit.
//
// Repository owners, maintainers, and GitHub bots are exempt. Run by the pr-limit job of
// pull-requests.yml.

const { createPrivilegeChecker } = require("./maintainers.js");

module.exports = async ({ github, context, core }) => {
  const MAX_OPEN_PRS = 2;
  const MAX_DAILY_PRS = 3;
  const WINDOW_MS = 24 * 60 * 60 * 1000;
  const MARKER = "<!-- pr-limit -->";

  const { owner, repo } = context.repo;
  const isPrivileged = createPrivilegeChecker(github, { owner, repo }, core);
  const guide = `https://github.com/${owner}/${repo}/blob/HEAD/.github/CONTRIBUTING.md#pull-request-review`;
  const byAge = (a, b) => Date.parse(a.created_at) - Date.parse(b.created_at) || a.number - b.number;

  const closeWithComment = async (number, reason) => {
    const body = [MARKER, reason, "", `See [Pull Request Review](${guide}).`].join("\n");
    const comments = await github.paginate(github.rest.issues.listComments, {
      owner,
      repo,
      issue_number: number,
      per_page: 100,
    });
    const previous = comments.find(
      (item) => item.user.type === "Bot" && item.body.includes(MARKER),
    );
    if (previous) {
      if (previous.body !== body) {
        await github.rest.issues.updateComment({ owner, repo, comment_id: previous.id, body });
      }
    } else {
      await github.rest.issues.createComment({ owner, repo, issue_number: number, body });
    }
    await github.rest.pulls.update({ owner, repo, pull_number: number, state: "closed" });
  };

  const enforceOpenLimit = async (login, authorOpen, closed) => {
    authorOpen.sort(byAge);
    if (authorOpen.length <= MAX_OPEN_PRS) return;
    const kept = authorOpen.slice(0, MAX_OPEN_PRS).map((item) => `#${item.number}`);
    for (const excess of authorOpen.slice(MAX_OPEN_PRS)) {
      await closeWithComment(
        excess.number,
        `Closing this pull request: contributors may have at most ${MAX_OPEN_PRS} open pull requests at a time (currently open: ${kept.join(", ")}). Please wait until an existing pull request is merged or closed, then reopen this one.`,
      );
      closed.add(excess.number);
      core.info(`#${excess.number}: closed (author ${login} exceeded ${MAX_OPEN_PRS} open PRs).`);
    }
  };

  // Manual sweep via workflow_dispatch: enforce MAX_OPEN_PRS across all open pull requests.
  if (context.eventName === "workflow_dispatch") {
    const openPulls = await github.paginate(github.rest.pulls.list, {
      owner,
      repo,
      state: "open",
      per_page: 100,
    });
    const byAuthor = new Map();
    for (const item of openPulls) {
      const user = item.user;
      if (!user || user.type === "Bot") continue;
      if (await isPrivileged(user.login, item.author_association)) continue;
      const key = user.login.toLowerCase();
      if (!byAuthor.has(key)) byAuthor.set(key, { login: user.login, pulls: [] });
      byAuthor.get(key).pulls.push(item);
    }
    const closed = new Set();
    for (const { login, pulls } of byAuthor.values()) {
      await enforceOpenLimit(login, pulls, closed);
    }
    return;
  }

  const pr = context.payload.pull_request;
  if (!pr || pr.state !== "open") return;

  const author = pr.user;
  if (!author || author.type === "Bot") return;

  const login = author.login;
  const lower = login.toLowerCase();

  if (await isPrivileged(login, pr.author_association)) return;

  // Allow maintainers to manually reopen a rate-limited pull request without fighting the bot.
  const sender = context.payload.sender;
  if (
    context.payload.action === "reopened" &&
    sender &&
    sender.login.toLowerCase() !== lower &&
    (await isPrivileged(sender.login))
  ) {
    return;
  }

  // Rule 1: at most MAX_OPEN_PRS concurrent open pull requests per author.
  const openPulls = await github.paginate(github.rest.pulls.list, {
    owner,
    repo,
    state: "open",
    per_page: 100,
  });
  const authorOpen = openPulls.filter((item) => item.user?.login?.toLowerCase() === lower);
  const closed = new Set();
  await enforceOpenLimit(login, authorOpen, closed);

  // Rule 2: at most MAX_DAILY_PRS newly created pull requests per author in 24 hours.
  if (context.payload.action === "opened") {
    const cutoff = Date.now() - WINDOW_MS;
    const issues = await github.paginate(github.rest.issues.listForRepo, {
      owner,
      repo,
      creator: login,
      state: "all",
      since: new Date(cutoff).toISOString(),
      per_page: 100,
    });
    const recentByNumber = new Map();
    for (const item of issues) {
      if (item.pull_request && Date.parse(item.created_at) >= cutoff) {
        recentByNumber.set(item.number, item);
      }
    }
    if (!recentByNumber.has(pr.number)) {
      recentByNumber.set(pr.number, {
        number: pr.number,
        state: pr.state,
        created_at: pr.created_at,
      });
    }
    const recent = [...recentByNumber.values()].sort(byAge);
    if (recent.length > MAX_DAILY_PRS) {
      for (const excess of recent.slice(MAX_DAILY_PRS)) {
        if (excess.state !== "open" || closed.has(excess.number)) continue;
        await closeWithComment(
          excess.number,
          `Closing this pull request: contributors may open at most ${MAX_DAILY_PRS} pull requests within 24 hours. Please wait before submitting another pull request.`,
        );
        core.info(
          `#${excess.number}: closed (author ${login} opened ${recent.length} PRs in 24h).`,
        );
      }
    }
  }
};

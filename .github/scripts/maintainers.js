// Shared maintainer/owner privilege check for pull request automation scripts.
//
// Keep MAINTAINERS in sync with ALLOWED in cla.js.

const MAINTAINERS = new Set(["chenyme"]);

function createPrivilegeChecker(github, { owner, repo }, core) {
  const cache = new Map();

  return async (username, association = null) => {
    if (!username) return false;
    const lower = username.toLowerCase();
    if (MAINTAINERS.has(lower)) return true;
    if (association === "OWNER" || association === "MEMBER") return true;
    if (cache.has(lower)) return cache.get(lower);

    let privileged = false;
    try {
      const { data } = await github.rest.repos.getCollaboratorPermissionLevel({
        owner,
        repo,
        username,
      });
      privileged = data.permission === "admin" || data.permission === "maintain";
    } catch (error) {
      core.info(`Could not check collaborator permission for ${username}: ${error.message}`);
    }
    cache.set(lower, privileged);
    return privileged;
  };
}

module.exports = { MAINTAINERS, createPrivilegeChecker };

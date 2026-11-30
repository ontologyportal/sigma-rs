/**
 * Independent GitHub and GitLab sessions. GitHub OAuth is restored from
 * /api/me; GitLab credentials stay on the server. The native apps sign in to
 * GitHub with the device flow instead and keep the token on the device (see
 * crates/desktop/src/github_auth.rs).
 */

import { defineStore } from "pinia";
import { gitlabRequest } from "../api/gitlab";
import { whoami } from "../api/github";
import { AVATAR_KEY, NATIVE_ENGINE } from "../constants";
import { nativeRequest } from "../services/native";

export interface GithubUser {
  name: string;
  login: string;
  avatarUrl: string;
}

/** The native app's signed-in profile, as the web build's /api/me. */
interface NativeProfile extends GithubUser {
  token: string;
}

/** A started device sign-in: the code to enter at `verificationUri`. */
export interface DeviceSignIn {
  userCode: string;
  verificationUri: string;
  expiresIn: number;
  interval: number;
}

/** One poll of a device sign-in. */
export type DevicePoll =
  | { status: "pending"; interval: number }
  | { status: "done"; profile: NativeProfile }
  | { status: "expired" }
  | { status: "denied" };

/** A remembered avatar image: `data` is `url`'s image as a data URL. */
interface StoredAvatar {
  url: string;
  data: string;
}

function readStoredAvatar(): StoredAvatar | null {
  try {
    const stored = JSON.parse(localStorage.getItem(AVATAR_KEY) ?? "null");
    return typeof stored?.url === "string" && typeof stored?.data === "string"
      ? stored
      : null;
  } catch {
    return null;
  }
}

/** `url`'s image as a data URL, at most 96 px across. */
async function fetchAvatar(url: string): Promise<string> {
  const sized = new URL(url);
  sized.searchParams.set("s", "96");
  const res = await fetch(sized);
  if (!res.ok) throw new Error(`avatar: HTTP ${res.status}`);
  const blob = await res.blob();
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(reader.result as string);
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(blob);
  });
}

function nativeGithub<T>(method: string, extra: object = {}): Promise<T> {
  return nativeRequest<T>("/github", { method, ...extra });
}

export const useAuthStore = defineStore("auth", {
  state: () => ({
    /** The token to send with GitHub API calls, or null when signed out. */
    token: null as string | null,
    user: null as GithubUser | null,
    gitlabUser: null as { login: string; server: string } | null,
    loginDialogOpen: false,
    logoutDialogOpen: false,
    storedAvatar: readStoredAvatar(),
    /** An avatar source that failed to load; the initial stands in for it. */
    brokenAvatar: null as string | null,
  }),
  getters: {
    githubSignedIn: (state) => state.user !== null,
    /** The avatar to show: the stored copy when it is this user's, so it
     *  survives a lost network; else the remote URL. */
    avatarSrc: (state): string | null => {
      const url = state.user?.avatarUrl;
      if (!url) return null;
      const src =
        state.storedAvatar?.url === url ? state.storedAvatar.data : url;
      return src === state.brokenAvatar ? null : src;
    },
    accountName: (state) => state.user?.name || state.user?.login || "",
  },
  actions: {
    /** Validate a personal token with GitHub and use it for this page only
     *  (the native apps keep it on the device). */
    async loginWithToken(value: string, signal?: AbortSignal) {
      const token = value.trim();
      if (!token) throw new Error("Enter a GitHub access token.");
      if (NATIVE_ENGINE) {
        const profile = await nativeGithub<NativeProfile>("save", { token });
        signal?.throwIfAborted();
        this.useNativeProfile(profile);
        return;
      }
      const user = await whoami(token, signal);
      signal?.throwIfAborted();
      this.token = token;
      this.setUser({
        name: user.name || user.login,
        login: user.login,
        avatarUrl: user.avatar_url,
      });
      this.loginDialogOpen = false;
    },

    /** Fetch the session's profile + token once at boot, in one call --
     *  /api/me returns both together (see functions/api/me/index.ts).
     *  Best-effort: a 401 (not logged in) or a network failure both just
     *  leave the page signed out. */
    async init() {
      await Promise.all([this.initGithub(), this.initGitlab()]);
    },

    /** Restore only GitLab profile metadata; credentials remain on the server. */
    async initGitlab() {
      const initialUser = this.gitlabUser;
      try {
        const result = await gitlabRequest<{
          user: { login: string; server: string } | null;
        }>("session");
        if (this.gitlabUser === initialUser) this.gitlabUser = result.user;
      } catch {
        // Preserve the displayed account if a network interruption prevents checking it.
      }
    },

    async initGithub() {
      if (NATIVE_ENGINE) {
        try {
          const profile = await nativeGithub<NativeProfile | null>("me");
          if (profile) this.useNativeProfile(profile);
        } catch {
          /* offline: stay signed out until GitHub answers */
        }
        return;
      }
      try {
        const res = await fetch("/api/me");
        if (res.ok) {
          const me = await res.json();
          if (this.token) return;
          this.token = me.token ?? null;
          this.setUser({
            name: me.name,
            login: me.login,
            avatarUrl: me.avatarUrl,
          });
          return;
        }
      } catch {
        /* offline, or the API is not deployed */
      }
      if (this.token) return;
      this.token = null;
      this.setUser(null);
    },

    /** Accept a GitLab connection only after server-side validation succeeds. */
    async loginWithGitlabToken(
      server: string,
      token: string,
      signal?: AbortSignal,
    ) {
      const account = await gitlabRequest<{ login: string; server: string }>(
        "login",
        { server, token },
        signal,
      );
      signal?.throwIfAborted();
      this.gitlabUser = account;
      return account;
    },

    useNativeProfile(profile: NativeProfile) {
      this.token = profile.token;
      this.setUser({
        name: profile.name,
        login: profile.login,
        avatarUrl: profile.avatarUrl,
      });
      this.loginDialogOpen = false;
    },

    /** Native apps: start a device sign-in: the code to show. */
    startDeviceSignIn(): Promise<DeviceSignIn> {
      return nativeGithub<DeviceSignIn>("start");
    },

    /** Native apps: ask once whether the device sign-in was approved,
     *  signing in when it was. */
    async pollDeviceSignIn(): Promise<DevicePoll> {
      const outcome = await nativeGithub<DevicePoll>("poll");
      if (outcome.status === "done") this.useNativeProfile(outcome.profile);
      return outcome;
    },

    /** Native apps: open GitHub's device page in the system browser. */
    openDeviceSignIn(): Promise<void> {
      return nativeGithub<void>("open");
    },

    /** Native apps: abandon the device sign-in in progress. */
    cancelDeviceSignIn(): Promise<void> {
      return nativeGithub<void>("cancel");
    },

    /** Sign out of GitHub from the header account dialog. */
    async logout() {
      if (NATIVE_ENGINE) await nativeGithub("logout").catch(() => {});
      else await fetch("/api/logout", { method: "POST" }).catch(() => {});
      this.token = null;
      this.setUser(null);
      this.logoutDialogOpen = false;
      this.loginDialogOpen = false;
    },

    async logoutGitlab() {
      const user = this.gitlabUser;
      await gitlabRequest("logout");
      if (this.gitlabUser === user) this.gitlabUser = null;
    },

    /** Sign in as `user` (null signs out), keeping a copy of the avatar so
     *  it still shows when the image can't be fetched. */
    setUser(user: GithubUser | null) {
      this.user = user;
      this.brokenAvatar = null;
      const url = user?.avatarUrl;
      if (!url) {
        this.storedAvatar = null;
        try {
          localStorage.removeItem(AVATAR_KEY);
        } catch {
          /* storage unavailable */
        }
        return;
      }
      if (this.storedAvatar?.url === url) return;
      fetchAvatar(url)
        .then((data) => {
          if (this.user?.avatarUrl !== url) return;
          this.storedAvatar = { url, data };
          try {
            localStorage.setItem(AVATAR_KEY, JSON.stringify(this.storedAvatar));
          } catch {
            /* storage full or unavailable: keep it for this page */
          }
        })
        .catch(() => {
          /* offline: the remote URL stays in use */
        });
    },

    /** The avatar image failed to load: show the initial instead. */
    avatarFailed(src: string | null) {
      if (src) this.brokenAvatar = src;
    },

    /** Try a failed avatar again, e.g. once the app is back in front. */
    retryAvatar() {
      if (this.brokenAvatar) this.setUser(this.user);
    },

    /** Offer OAuth or a personal token, including after anonymous rate limits. */
    openLoginDialog() {
      this.loginDialogOpen = true;
    },
  },
});

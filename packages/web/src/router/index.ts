/**
 * Tabs + URL routing. Path-based (`/edit?file=Merge.kif&l=100`), served by
 * the SPA fallback (Cloudflare `_redirects`, Vite dev server). Legacy
 * `?tab=` bookmarks redirect onto the real path.
 *
 * The route query is the single source of truth for everything carried in
 * the URL: views derive their state from it and change it only through
 * `navigate`/`updateParams`.
 */

import { defineAsyncComponent, type Component } from "vue";
import {
  createRouter,
  createWebHistory,
  type LocationQuery,
  type LocationQueryRaw,
  type RouteLocationRaw,
} from "vue-router";
import { BASE, PROMOTE_TABS, TABS, type TabName } from "../constants";
import { useKBStore } from "../stores/kb";

export type { TabName };

export const router = createRouter({
  history: createWebHistory(BASE),
  routes: [
    {
      name: "browse",
      path: "/",
      alias: "/browse",
      component: () => import("../views/BrowseTab.vue"),
    },
    {
      name: "visualize",
      path: "/visualize",
      component: () => import("../views/VisualizeTab.vue"),
    },
    {
      name: "translate",
      path: "/translate",
      component: () => import("../views/TranslateTab.vue"),
    },
    {
      name: "prover",
      path: "/prover",
      component: () => import("../views/AskTellTab.vue"),
    },
    {
      name: "audit",
      path: "/audit",
      component: () => import("../views/AuditTab.vue"),
    },
    {
      name: "edit",
      path: "/edit",
      component: () => import("../views/EditTab.vue"),
    },
    {
      name: "wordnet",
      path: "/wordnet",
      component: () => import("../views/WordNetTab.vue"),
    },
    {
      name: "diagnostics",
      path: "/diagnostics",
      component: () => import("../views/DiagnosticsTab.vue"),
    },
    { name: "kb", path: "/kb", component: () => import("../views/KbTab.vue") },
    // Sub-tabs of the Knowledge base tab.
    { path: "/sources", redirect: { name: "kb", query: { view: "sources" } } },
    {
      name: "problems",
      path: "/problems",
      component: () => import("../views/ProblemsTab.vue"),
    },
    // The chat layout's conversation; not a tab (App.vue routes away from it
    // in the other layouts).
    {
      name: "chat",
      path: "/chat",
      component: () => import("../views/ChatTab.vue"),
    },
    // The encyclopedia layout's front page and ask/tell results; not a tab
    // either.
    {
      name: "pedia",
      path: "/pedia",
      component: () => import("../views/PediaTab.vue"),
    },
    { path: "/:pathMatch(.*)*", redirect: { name: "browse" } },
  ],
});

// Legacy `?tab=` bookmarks (the old query-string scheme) resolve onto the
// real path, dropping the query param.
router.beforeEach((to) => {
  if (to.name !== "browse") return true;
  const legacy = to.query.tab;
  if (
    typeof legacy !== "string" ||
    !(TABS as readonly string[]).includes(legacy)
  )
    return true;
  const query = { ...to.query };
  delete query.tab;
  return { name: legacy, query, replace: true };
});

// Promote-gated tabs are unusable while the KB is being axiomatized: bounce
// a navigation there back to Browse. App.vue handles evicting a tab that is
// already showing when promotion starts, and returning to it afterwards.
router.beforeEach((to) => {
  const kb = useKBStore();
  if (kb.promoting && PROMOTE_TABS.includes(to.name as TabName))
    return { name: "browse" };
  return true;
});

// Every tab is returned to where it was left (its last query), so a visit
// elsewhere never resets a man page, a filter, or an open file. Insertion
// order is recency order: an entry is re-inserted on every visit.
const lastQuery = new Map<TabName, LocationQuery>();
router.afterEach((to) => {
  const tab = to.name as TabName;
  if (!tab) return;
  lastQuery.delete(tab);
  lastQuery.set(tab, { ...to.query });
});

/** Navigate to `tab` at the query it was last left on. */
export function revisit(tab: TabName) {
  return navigate(tab, lastQuery.get(tab));
}

/** The most recently visited tab not in `exclude`, else `fallback`. */
export function recentTab(
  exclude: readonly TabName[],
  fallback: TabName,
): TabName {
  const tabs = [...lastQuery.keys()].reverse();
  return tabs.find((t) => !exclude.includes(t)) ?? fallback;
}

const views = new Map<TabName, Component>();

/** `tab`'s view, from its route record, for rendering outside the
 *  `<router-view>` (the IDE layout's panes and TabDialog). */
export function viewComponent(tab: TabName): Component {
  let view = views.get(tab);
  if (!view) {
    const record = router.getRoutes().find((r) => r.name === tab);
    const loader = record?.components?.default;
    if (!loader) throw new Error(`no route component for tab "${tab}"`);
    view =
      typeof loader === "function"
        ? defineAsyncComponent(loader as () => Promise<Component>)
        : loader;
    views.set(tab, view);
  }
  return view;
}

/** The active tab. */
export function currentTab(): TabName {
  return (router.currentRoute.value.name as TabName) ?? "browse";
}

function toQuery(obj: Record<string, unknown> | undefined): LocationQueryRaw {
  const query: LocationQueryRaw = {};
  for (const [k, v] of Object.entries(obj || {})) {
    if (v != null && v !== "") query[k] = String(v);
  }
  return query;
}

/** Push a history entry for `tab` with `query`. Every cross-tab jump goes
 *  through here so param naming stays consistent. */
export function navigate(tab: TabName, query?: Record<string, unknown>) {
  const to: RouteLocationRaw = { name: tab, query: toQuery(query) };
  return router.push(to);
}

/** Replace the query on the current route -- keeps the address bar
 *  shareable without a history entry per keystroke/filter change. */
export function updateParams(query: Record<string, unknown>) {
  return router.replace({
    name: currentTab(),
    query: toQuery(query),
  });
}

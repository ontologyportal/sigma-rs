<script setup lang="ts">
/** The desktop app's project: the config.xml the KB comes from, choosing
 *  it again, and the bundled `sumo` command-line tool. */
import { onMounted, ref } from "vue";
import {
  cliStatus,
  forgetProject,
  installCli,
  projectInfo,
  type CliStatus,
  type ProjectInfo,
} from "../../services/project";
import { errMsg } from "../../utils/format";

const projectShown = ref<ProjectInfo | null>(null);
const projectBusy = ref(false);
const projectNote = ref("");

/** The bundled `sumo` command-line tool, and what installing it did. */
const cliShown = ref<CliStatus | null>(null);
const cliBusy = ref(false);
const cliLog = ref<string[]>([]);

onMounted(async () => {
  [projectShown.value, cliShown.value] = await Promise.all([
    projectInfo().catch(() => null),
    cliStatus().catch(() => null),
  ]);
});

async function onInstallCli() {
  cliBusy.value = true;
  cliLog.value = [];
  try {
    const { log, status } = await installCli();
    cliLog.value = [...log, "Open a new terminal to use sumo there."];
    cliShown.value = status;
    projectShown.value = await projectInfo().catch(() => projectShown.value);
  } catch (e) {
    cliLog.value = [errMsg(e)];
  } finally {
    cliBusy.value = false;
  }
}

/** Choose the project again: the app starts over and asks, as on its
 *  first run (ProjectSetup). */
async function changeProject() {
  projectBusy.value = true;
  projectNote.value = "";
  try {
    projectShown.value = await forgetProject();
    projectNote.value = "Restarting...";
    location.reload();
  } catch (e) {
    projectNote.value = errMsg(e);
  } finally {
    projectBusy.value = false;
  }
}
</script>

<template>
  <section class="project" aria-label="Project">
    <h4>Knowledge base</h4>
    <p v-if="projectShown?.config" class="hint">
      The KB and its settings come from <code>{{ projectShown.config }}</code
      ><template v-if="!projectShown.exists">
        (created when you change one)</template
      >.
      <template v-if="projectShown.kb">
        The KB is <strong>{{ projectShown.kb }}</strong
        >, from <code>{{ projectShown.kbDir }}</code
        >.
      </template>
    </p>
    <p v-else-if="projectShown" class="hint">
      No project: the KB is kept in the app's own storage, and settings are not
      written to a <code>config.xml</code>.
    </p>
    <div class="actions">
      <button
        class="btn ghost"
        type="button"
        :disabled="projectBusy"
        title="Restart the app and choose the config.xml and KB folder again"
        @click="changeProject"
      >
        Change…
      </button>
    </div>
    <p v-if="projectNote" class="hint">{{ projectNote }}</p>
    <template v-if="cliShown?.bundled">
      <h4>Command-line tool</h4>
      <p class="hint">
        <template v-if="cliShown.installed">
          The <code>sumo</code> command-line tool is installed at
          <code>{{ cliShown.installed }}</code
          >.
        </template>
        <template v-else>
          The <code>sumo</code> command-line tool can be installed in
          <code>{{ cliShown.home }}</code
          >, with a starter config.xml, as its installer would.
        </template>
      </p>
      <div class="actions">
        <button
          class="btn ghost"
          type="button"
          :disabled="cliBusy"
          title="Put sumo in $SIGMA_HOME/bin, set SIGMA_HOME and PATH for new terminals, and write a starter config.xml if there is none"
          @click="onInstallCli"
        >
          {{
            cliBusy
              ? "Installing…"
              : cliShown.installed
                ? "Reinstall command-line tool"
                : "Install command-line tool"
          }}
        </button>
      </div>
      <ul v-if="cliLog.length" class="hint cli-log">
        <li v-for="(line, i) in cliLog" :key="i">{{ line }}</li>
      </ul>
    </template>
  </section>
</template>

<style scoped>
h4 {
  margin: 0 0 6px;
  font-size: 13px;
}
.actions + h4,
.hint + h4 {
  margin-top: 22px;
}
.hint {
  margin: 0 0 10px;
  font-size: 13px;
  overflow-wrap: anywhere;
}
.actions {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
}
.cli-log {
  margin: 8px 0 0;
  padding-left: 18px;
}
</style>

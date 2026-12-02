# Patch 2 · Argomenti per record nelle esecuzioni indirette

Su questo branch il percorso sperimentale è disattivato di default. Impostare `VICTORY_GPU_DRIVEN_INDIRECT=0` prima di avviare lo stesso eseguibile per il confronto A/B. Tenere uguali tutti gli altri flag, inclusi `VICTORY_INDIRECT_BATCH` e `VICTORY_INDIRECT_MERGE`. Il percorso richiede il clamp a batch già disponibile (modalità 1 o 2).

L'esperimento usa l'ABI shader esistente. La firma dipende dalla root signature host e include i DWORD di user data e i root descriptor CBV/SRV/UAV che il layout può rappresentare. L'eventuale root UAV diretto ammesso deve essere di sola lettura per lo shader. La conversione GPU inserisce il prefisso di binding nel record prima dei parametri draw, dispatch o mesh dispatch. Gli argomenti prodotti dalla GPU rimangono nel percorso GPU. Chiamate adiacenti con la stessa PSO, stato fisso compatibile e record contigui vengono emesse in ordine originale. Gli argomenti condivisi mantengono un unico job di clamp all'interno del batch, con la carica budget delle singole esecuzioni.

Restano sul percorso precedente le vere descriptor table host, l'indicizzazione dinamica dell'heap delle risorse, le pipeline con scritture di buffer, i buffer di conteggio, i comandi indicizzati e quelli che richiedono VB o preparazioni specifiche. In particolare, le view bounded che usano tabelle da un descrittore conservano la semantica di bounding originale. Questa revisione non cambia traduzione DXIL, cache shader, ordine delle PSO o gestione texture/VRAM.

In **Actions → Build Equinox diagnostics**, scegliere `gpu-driven-submission` e scaricare l'artifact `victory-equinox-diagnostics-windows-x64`. Per un test A/B da cmd, dalla cartella del launcher, partire per esempio così.

```bat
set "VICTORY_GPU_DRIVEN_INDIRECT=0"
call Play-VIctory.cmd
```

Per la prova B ripetere con `VICTORY_GPU_DRIVEN_INDIRECT=1`. La riga `indirect submission A/B sample` riporta `enabled`, `frames`, richieste accettate, chiamate host emesse, chiamate e record estesi, chiamate risparmiate all'interno delle run estese, preparazione CPU e frametime medio. I tempi sono normalizzati per frame e i contatori sono totali della finestra. Confrontare finestre equivalenti a cache calda e considerare il conteggio `host_calls` in A e B per misurare il guadagno effettivo. Le pipeline compatibili effettivamente incontrate dipendono dalla scena e dalla configurazione.

Verificare la parità grafica e l'assenza di nuovi errori con build diagnostica e Debug Layer in un run separato. Le prove a cronometro vanno fatte con cattura e Debug Layer spenti. Il flag a zero costituisce il rollback operativo.

## Patch 2.1 · Motivi di fallback

La riga `indirect submission A/B sample` conta il primo vincolo che ha mandato ogni esecuzione accettata sul percorso precedente, con switch sperimentale attivo. `fallback_reason_descriptor_table` indica una root view bounded che equivale a una vera tabella host. `fallback_reason_table_preparation` indica invece il lavoro lato host sui descrittori del gioco. `fallback_reason_heap_indexing` individua uno shader che usa già l'heap delle risorse SM 6.6. I contatori `layout`, `signature`, `root_view` e `batch_packing` distinguono rispettivamente metadati o ABI incompatibili, firma rifiutata, binding non risolto e impossibilità di produrre il record. Con il livello di log debug, `indirect layout fallback` riporta il primo rifiuto della pipeline al momento in cui ne viene valutata la compatibilità.

La Patch 2.1 conserva il percorso delle risorse e i controlli grafici della Patch 2. La traccia precedente conferma che il clamp a batch era attivo e che nessuna chiamata estesa è stata emessa. I dati precedenti non identificano la famiglia da migrare, perché il rifiuto di layout era un unico valore.

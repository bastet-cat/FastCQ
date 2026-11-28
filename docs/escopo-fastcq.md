# FastCQ — Escopo do produto

**Estado:** definição de produto e refinamento técnico local, autorizados para implementação nesta sessão. **Data:** 27 de novembro de 2026.

Este documento consolida a especificação original, as decisões da conversa, os resultados do experimento e o trabalho pendente. Os requisitos descrevem o produto pretendido. A seção 14 descreve o que já existe e o que foi medido. A promoção do experimento para produto preserva o código existente como base.

A redação usa português técnico simplificado inspirado no [ASD-STE100 Simplified Technical English](https://www.asd-ste100.org/about_STE.html). O padrão se aplica ao inglês. Esta adaptação usa frases curtas, voz ativa e termos consistentes, sem declarar conformidade formal.

## 1. Objetivo e fronteiras

O FastCQ é uma biblioteca incorporável, implementada em Rust, para mapear, versionar e consultar a estrutura de um repositório Git. Deve permitir que agentes de IA e ferramentas de análise encontrem código, entendam mudanças, calculem impacto e recuperem contexto com evidência da origem.

- O Git é a fonte de verdade para commits e referências. O FastCQ mantém uma representação estrutural consultável e reconstruível.
- O mapa estrutural deve cobrir o histórico alcançável desde o primeiro commit até as referências selecionadas, mais alterações locais quando solicitado.
- O núcleo deve operar localmente com Turso Database embarcado. A biblioteca deve funcionar sem serviço do FastCQ, Turso Cloud, LLM ou banco de grafos ou vetores externo.
- O Maat é um consumidor futuro. Ele decide quando indexar e como apresentar os resultados. A API nativa é Rust. O mecanismo de integração com o Maat, escrito em Go, permanece aberto.
- O produto é uma biblioteca Rust. O watcher de sistema de arquivos faz parte da biblioteca; o consumidor controla sua criação e seu ciclo de vida. Processos, CLI e transportes ficam fora do escopo.
- A sequência de desenho acordada é impacto, fluxo, busca e contexto. A implementação das etapas seguintes começa após o alinhamento do plano.
- O nome do produto é **FastCQ**. Use **cqdb** para a convenção de armazenamento, com arquivos como `codebase.cqdb`. A documentação e os comentários usam linguagem de produto.

## 2. Vocabulário

| Termo | Definição |
|---|---|
| AST | Árvore sintática normalizada. A árvore concreta do Tree-sitter é uma entrada da normalização. |
| Repositório lógico | Unidade estável de identidade, armazenamento e isolamento. Pode existir sem remote. |
| Remote | Endereço Git associado a um repositório lógico. Mantém seu próprio conjunto de referências observadas. |
| Revisão | Commit Git ou estado identificado da pasta de trabalho. Uma edição local não altera um commit. |
| Snapshot | Estado completo de uma revisão para consulta. Pode ser representado por uma raiz e referências a dados compartilhados. |
| Projeção | Índice derivado e reconstruível, por exemplo símbolos, relações ou embeddings. |
| Proveniência | Vínculo com repositório, revisão, caminho, intervalo e método de análise. Inclui confiança quando aplicável. |
| Retro-varredura | Preenchimento retomável de uma projeção para revisões anteriores. |
| DAG de commits | Grafo acíclico definido pela relação entre commits e parents. |
| Merkle DAG estrutural | Grafo acíclico de objetos sintáticos identificados pelo conteúdo. |
| Grafo de relações | Relações entre arquivos, módulos ou símbolos. Pode conter ciclos. |

## 3. Domínios e responsabilidades

| Domínio | Responsabilidade |
|---|---|
| Histórico estrutural | Ler o Git, versionar estruturas e reconstruir revisões. |
| Recuperação de contexto | Consultar impacto, fluxo, símbolos, estrutura e significado. Explicar os resultados. |
| Ciclo de vida do repositório | Registrar identidade, checkouts, remotes e referências. Coordenar indexação, reindexação e sincronização. |
| Interpretação de linguagens | Identificar gramáticas. Extrair, normalizar e classificar estruturas e relações. |
| Infraestrutura | Persistir objetos e projeções, codificar packs e fornecer adaptadores de transporte. |

Usar Domain Analysis para validar os limites e o vocabulário. Usar Domain Grouping para transformar os limites em módulos. Aplicar Rust Skills ao desenho de APIs e crates quando o conteúdo publicado estiver acessível no catálogo do Maat. Usar Duplicated Domain Detection depois do agrupamento se houver responsabilidades duplicadas. A organização futura por crates deve seguir os limites do domínio e evitar ciclos de dependência.

## 4. Identidade, isolamento e caminhos

**REP-01.** Criar um identificador estável ao registrar um repositório local. A identidade deve sobreviver à mudança de pasta e à associação posterior de um remote. Registrar separadamente a localização de cada checkout e o estado de cada worktree.

**REP-02.** Aceitar repositórios sem provedor. Um caminho conceitual para eles é `<data-dir>/local/<id-repositório>/`. Para remotes, usar a hierarquia `<data-dir>/<provedor>/<proprietário>/<repositório>/`. Exemplos são `github/acme/api/` e `bitbucket/acme/api/`. A URL canônica do remote identifica sua associação. O caminho em disco organiza o armazenamento.

**REP-03.** Quando o usuário adicionar um remote ao repositório que já indexou, detectar o vínculo com o repositório lógico. Reconciliar as referências remotas com os commits e a ancestralidade conhecidos. Reutilizar objetos estruturais, commits e projeções válidas. Preservar as visões local e remota, cada uma com suas referências. Um push que mantém os commits não exige reprocessar o histórico conhecido.

**REP-04.** Preservar a origem e o alcance das referências de cada remote. O nome da pasta, o nome do remote e hashes em comum, isoladamente, não autorizam fundir repositórios. Forks, espelhos e remotes divergentes devem ter comportamento explícito. Um force-push altera alcance e referências. Ele não altera o conteúdo de commits já armazenados.

**REP-05.** Isolar dados por repositório. Não fazer deduplicação global na primeira entrega. O local físico da base e a forma de materializar as duas visões, por aliases ou índices de referências, ficam para o desenho técnico. Medir o custo de qualquer cópia física.

**Aceite.** Indexar um repositório recém-criado sem remote. Criar commits. Adicionar e publicar em um remote. Conferir que a identidade permaneceu, que o histórico conhecido foi reutilizado e que as duas visões podem ser consultadas. Repetir com remotes independentes, divergência, mudança de caminho e mais de uma worktree.

## 5. Ingestão, reindexação e publicação

**IDX-01.** Usar preferencialmente gix para ler repositórios locais e remotos. Descobrir branches, tags, commits, trees e blobs. Preservar o OID do commit e a ordem dos parents. Mapear arquivos adicionados, removidos e alterados. Detectar renomeações quando houver evidência. Evitar checkouts integrais e a exigência de manter uma cópia Git remota após a ingestão.

**IDX-02.** Mapear todos os commits alcançáveis nas referências selecionadas. Distinguir commits conhecidos dos alcançáveis pelas referências atuais. Atualizar alcance após criar, mover ou remover referências. Em um merge, reconstruir o estado da árvore resultante e permitir diff contra cada parent.

**IDX-03.** Identificar o estado publicado por repositório, referência ou worktree, revisão e versão do indexador. Uma worktree pode conter alterações ainda não commitadas. Consultas a um commit devem permanecer estáveis quando a pasta de trabalho mudar.

**IDX-04.** Processar blobs inéditos por linguagem, gramática, formato e perfil. Reutilizar dados de arquivos intactos. Usar parsing incremental quando houver árvore anterior e edições confiáveis. Nos demais casos, analisar integralmente apenas o arquivo alterado. Reavaliar relações afetadas em arquivos intactos quando uma mudança de assinatura, módulo ou escopo puder alterar a resolução.

**IDX-05.** No modo listener, tratar eventos do sistema de arquivos como sinais para ler o estado atual. Agrupar eventos repetidos. Tratar criação, alteração, exclusão, rename e salvamento atômico. Reconciliar o estado quando houver perda de eventos ou falha do watcher. Atualizar as métricas após a publicação.

**IDX-06.** Executar indexação de forma assíncrona, incremental e idempotente. Publicar o novo snapshot de forma atômica, com guarda contra atualização concorrente de uma base obsoleta. Manter o último snapshot completo disponível durante a atualização. Expor progresso, falhas, cobertura e retomada pela API Rust.

**IDX-07.** Aplicar filtros de arquivos, incluindo suporte a regras de exclusão e limites configuráveis. Para integração com o Maat, validar a política de arquivos rastreados e `.gitignore` e o tratamento de binários, segredos, gerados e arquivos grandes. Registrar motivos de exclusão. Definir explicitamente a política para arquivos locais ainda não rastreados.

## 6. Parsing, fidelidade e representação estrutural

**AST-01.** Usar Tree-sitter com adaptadores de linguagem. Cada adaptador define identificação, gramática, tipos, campos, símbolos, comentários, literais, tratamento de erro e regras de preservação. Rust e Go são linguagens iniciais de entrada. A biblioteca é escrita em Rust. A base atual também aceita TypeScript/TSX e JavaScript/JSX. Python, Java, C#, C, C++ e SQL pertencem à expansão prevista.

| Perfil | Informação preservada |
|---|---|
| Structural | Tipos, hierarquia, ordem, campos, identificadores, operadores, literais relevantes, modificadores e estruturas de controle. Descarta detalhes cosméticos quando seguro. |
| Semantic-oriented | Estende o perfil Structural com documentação relevante, anotações, diretivas e dados necessários à análise e resolução de símbolos. |
| Lossless | Preserva os dados necessários para reconstruir os arquivos suportados, byte a byte. É opcional. |

**AST-02.** Preservar elementos que afetam o comportamento. Considerar indentação do Python, comentários com diretivas, macros, preprocessadores e literais sensíveis à formatação. Identificar a fidelidade e a cobertura dos dados retornados.

**STO-01.** Usar codificação binária especializada. Não usar JSON como formato primário, uma linha SQL por nó, UUID por nó, nomes de tipos repetidos ou snapshots completos por regra. Separar topologia, tipos, valores, campos, referências e metadados. Usar inteiros compactos e hashes binários.

**STO-02.** Endereçar estruturas pelo conteúdo. Calcular BLAKE3 sobre uma sequência canônica com delimitação inequívoca. Incluir formato, linguagem, gramática, perfil, tipo, valor, campos e filhos ordenados. Excluir posições absolutas da identidade quando não afetarem o significado. IDs locais de dicionário devem permanecer estáveis na base e independentes dos hashes portáveis.

**STO-03.** Avaliar deduplicação no nível de arquivo, declaração, função, classe, bloco e subárvore. Escolher granularidade pelo custo líquido, incluindo hashes, referências, índices e leitura. Referências internas podem usar IDs compactos. Dicionários por repositório podem cobrir tipos, campos, caminhos, símbolos, operadores, palavras reservadas e literais recorrentes. Comparar varint, bit packing, prefixos, front coding, frequência e deltas.

**STO-04.** Avaliar Balanced Parentheses, LOUDS, DFUDS e variantes híbridas. A referência de dois bits por nó vale para a topologia, sem tipos, valores ou índices auxiliares. Medir o custo de rank e select. A representação deve permitir navegação por pai, primeiro filho, próximo irmão, profundidade, ancestral, descendente, tamanho da subárvore, pré-ordem e pós-ordem.

**STO-05.** Agrupar objetos em packs com identificação, versão, codec, índice, payload, checksum, tamanhos e referências. Avaliar blocos de 16 KiB a 1 MiB. Medir latência, compressão e amplificação de leitura. Usar Zstandard inicialmente. Avaliar nível, dicionários treinados e agrupamento por linguagem, categoria ou tipo de delta. Usar leitura parcial e zero-copy onde forem viáveis. Dados comprimidos exigem descompressão para navegar, salvo consultas atendidas por índices separados ou blocos já em cache.

**STO-06.** Avaliar compressão por DAG, gramáticas de árvores, TreeRePair e extração de padrões repetidos somente com corpus e ganho mensurável. Separar a estrutura navegável e o formato comprimido.

**DIF-01.** Comparar hashes e ignorar subárvores idênticas. Produzir diff determinístico com INSERT, DELETE, UPDATE, MOVE e REORDER. Validar a aplicação do diff pelo hash de destino. Avaliar correspondência de árvores e técnicas do GumTree. Renomeação, extração, inline e mudanças de assinatura, literal ou operador são interpretações possíveis.

**DIF-02.** Escolher entre delta, snapshot compacto e referência existente pelo custo total e limite de reconstrução. Avaliar persistir um delta principal em merges e derivar outros. Usar checkpoints adaptativos quando profundidade, volume, frequência ou latência justificarem. Uma raiz persistente que permite leitura eficiente pode tornar o checkpoint desnecessário.

## 7. Persistência, concorrência e integridade

- Usar **Turso Database embarcado**, com o crate oficial `turso`. A primeira implementação com libSQL foi corrigida. libSQL permanece como referência histórica. SQLite é o backend de comparação planejado. A direção do produto é uma biblioteca complementar que embarca Turso sem fork.
- Separar o motor estrutural da persistência. Definir operações para transações, packs, hashes, commits, dicionários, referências, migração, compactação e recuperação. Validar na versão fixada as transações, a contenção, I/O, BLOBs, limites, falhas, compactação e capacidades vetoriais. As APIs e o SQL de SQLite, libSQL e Turso exigem verificação própria.
- A base por repositório deve ser portátil após o procedimento suportado de fechamento ou checkpoint. Contabilizar sidecars até confirmar sua dispensabilidade para reabrir. O usuário dispensou o WAL de SQLite como requisito de produto local. Isso não autoriza desabilitar mecanismos transacionais do engine. O remoto paralelo pode empregar um log durável interno.
- Separar CPU de I/O. Avaliar Tokio, Rayon, filas limitadas, backpressure, caches e lotes de escrita. Comparar writer dedicado com acesso concorrente. Respeitar dependências do DAG dos commits, limites de memória e trabalho paralelo entre repositórios.
- Validar hashes, checksums, entradas, decoder e limites de descompressão. Limitar tamanho, profundidade e tempo de análise. Não executar código ou hooks do repositório. Controlar symlinks e evitar registrar fonte, literais ou segredos. Usar migrações transacionais e fuzzing de entradas binárias. Justificar, documentar e testar qualquer `unsafe`.
- Priorizar correção e integridade, armazenamento, consultas, memória, ingestão, portabilidade, simplicidade operacional e extensibilidade, nessa ordem. Registrar exceções como decisões arquiteturais documentadas.
- Validar maturidade, disponibilidade, compatibilidade e licença das dependências. As opções incluem bitvec, sux, Roaring, rkyv, memmap2, tracing, OpenTelemetry e Criterion. Usar somente quando houver função e ganho demonstráveis.

## 8. Compatibilidade com a Codebase Memory do Maat

O modelo deve cobrir três conjuntos de dados vinculados pela revisão.

1. **Histórico estrutural.** Commits, parents, referências, estados de arquivos, raiz estrutural e ASTs.
2. **Snapshots e registros de codebase.** Estado publicado, arquivos, símbolos, módulos, relações, fluxos, entradas, testes, configurações, documentação, resumos, convenções, observações e trechos. Incluir os tipos exigidos na integração.
3. **Projeções de consulta.** Índices de símbolos, relações, trechos e embeddings. Versionar cada projeção e permitir reconstrução independente.

Para compatibilidade, preservar os tipos de evidência usados no Maat, como texto, AST, Git e inferência. Um resultado deve informar método, confiança, revisão, caminho, intervalo e versão do indexador quando disponíveis. Validar filtros, retenção, publicação com guarda de revisão, limites de arquivos e concorrência e política de chamadas externas. Manter a fronteira entre a memória de documentos do Maat e seu índice de código.

| Consulta do Maat | Dados necessários | Comportamento a validar |
|---|---|---|
| `codebase_impact` | Mudanças, símbolos, relações reversas e evidência | Dependentes diretos e transitivos. |
| `codebase_trace` | Relações dirigidas, origem, destino e evidência | Caminhos possíveis entre pontos. |
| `codebase_how` | Entradas, fluxos, relações, módulos e trechos | Explicação sustentada por evidência. |
| `codebase_find` | Índices de símbolos e estrutura. Projeção semântica quando disponível | Encontrar entidades no escopo solicitado. |
| `codebase_context` | Resultados, subárvores, trechos e orçamento | Entregar contexto seletivo e rastreável. |
| `codebase_detect_changes` | Revisões, mudanças de arquivo e de símbolos | Identificar alterações, inclusive exclusões. |
| `codebase_status` | Snapshot atual, cobertura, jobs e falhas | Informar o estado publicado e o progresso da indexação. |
| `codebase_evidence` | Revisão, localização, método e confiança | Recuperar a origem de um resultado. |

O mapeamento indica o alvo de compatibilidade. Conferir os contratos concretos do Maat antes de fechar tabelas, tipos de API e integração Rust–Go.

## 9. Impacto, fluxo, busca e contexto

### 9.1 Impacto

**IMP-01.** Aceitar repositório, revisão ou worktree indexada e um símbolo, arquivo ou diff. Aceitar limites de profundidade e quantidade de resultados. Usar, inicialmente, relações de chamada, referência, importação e dependência de módulos.

**IMP-02.** Percorrer relações no sentido inverso, com controle de ciclos. Distinguir dependentes diretos e transitivos e informar a distância. Incluir testes quando houver relação rastreável. Retornar um caminho explicativo por resultado e a proveniência de cada aresta.

**IMP-03.** Distinguir relações resolvidas de candidatas sintáticas. Sinalizar cobertura parcial, ambiguidades e truncamento. Em uma exclusão, consultar a revisão anterior para descobrir consumidores e verificar quais ainda existem na revisão nova.

**Exemplo.** Uma mudança em `validate_token` pode afetar diretamente `authenticate` e indiretamente `handle_request`. Cada passo deve apontar para o código que sustenta a relação.

**Aceite.** Verificar casos direto e transitivo, ciclos, remoção, chamador intacto cuja resolução mudou, nomes iguais em módulos diferentes e cobertura parcial. Medir uma consulta direta e uma consulta de alta conectividade. Repetir durante retro-varredura.

### 9.2 Fluxo

**FLX-01.** Aceitar um ponto de entrada e, opcionalmente, um destino. Percorrer as relações na direção das chamadas e demais dependências configuradas. Retornar caminhos possíveis, com método, confiança e localização por etapa. Aplicar limites de profundidade e de caminhos, lidar com ciclos e informar quando faltarem relações.

**FLX-02.** Interpretar o resultado segundo a cobertura da análise. Um caminho inferido estaticamente é uma possibilidade. Fluxos de controle e de dados detalhados dependem de extensões próprias.

**Aceite proposto.** Consultar entrada até destino, alternativas, ciclos, destinos inalcançáveis e relações sem resolução. Verificar cada passo contra o código da revisão pedida.

### 9.3 Busca estrutural, símbolos e contexto

**QRY-01.** Consultar commit, AST de arquivo, subárvore por seletor, diff estrutural, histórico de símbolo ou arquivo, referências, símbolos alterados, tipos sintáticos e comparação de subárvores. Aceitar escopo por repositório, branch, commit, período, linguagem, arquivo, símbolo e subárvore. Ler sob demanda e impor limites de resultado.

**QRY-02.** Identificar símbolos por escopo, localização lógica, assinatura e evidência de renomeação. Distinguir ocorrências de grafia, referências sintáticas e referências resolvidas. Permitir rastrear a última alteração de uma função e localizar o commit de uma mudança estrutural relevante.

**QRY-03.** Oferecer snapshot do HEAD e estado local identificável. Medir tempo para materializar o snapshot, tamanho bruto e comprimido e custo de uso em memória. Redis foi discutido como destino opcional para um snapshot, sujeito à medição. Estruturas comprimidas podem precisar de decodificação para consultas.

**QRY-04.** Entregar contexto seletivo pela API Rust, com expansão progressiva e limite de resposta configurável. Incluir somente trechos relevantes e fornecer links lógicos para a fonte e a revisão. Indicar a cobertura de busca e se o orçamento limitou a resposta. A contagem exata de tokens depende do tokenizer do consumidor.

### 9.4 Busca semântica

**SEM-01.** Buscar por significado ou intenção. Busca exata de símbolos e busca textual de palavras são capacidades distintas. Um futuro índice léxico para comentários, documentação e texto histórico depende da fonte disponível e de avaliação própria de FTS. A busca semântica é a capacidade discutida para a primeira expansão.

**SEM-02.** Armazenar embeddings em projeção derivada e independente da identidade do AST. A projeção pode compartilhar o ambiente de persistência do Turso, desde que possa ser desativada, reconstruída e versionada em separado. Evitar tornar vetores ou modelos um requisito para funções determinísticas da biblioteca.

**SEM-03.** Identificar o perfil por provedor, modelo, revisão, dimensão, versão do chunker e identidade do template de entrada. Identificar chunks pelo conteúdo. Associar cada ocorrência ao commit ou worktree, arquivo, seletor de AST e símbolo quando houver. Reutilizar o embedding de um chunk idêntico sob o mesmo perfil. Preservar cada localização separadamente.

**SEM-04.** Expor cobertura por revisão e perfil. Diferenciar revisão indisponível, cobertura parcial e ausência de resultados. Invalidar projeções obsoletas diante de mudança do perfil e impedir acesso involuntário a trechos de outra revisão. Confirmar suporte vetorial e estratégia de índice na versão fixada do Turso.

## 10. Retro-varredura e prioridade

1. Indexar e publicar primeiro o estado atual solicitado. Criar a cobertura semântica inicial para HEAD ou a worktree identificada.
2. Registrar as referências e o conjunto de revisões da retro-varredura. Registrar intenção, perfil, itens concluídos, pendências, erros e ponto de retomada.
3. Processar o histórico em lotes pequenos. Resolver o estado correto de cada revisão. Reutilizar análise e embeddings válidos. Salvar cobertura e progresso de forma consistente. Publicar apenas estados completos como completos.
4. Dar prioridade ao estado atual quando houver edição local, novo commit ou pedido de reindexação. Ceder entre lotes e retomar o histórico a partir do progresso persistido. Evitar que o histórico publique uma revisão antiga sobre a atual.
5. Atualizar alcance quando as referências mudarem. Definir política para histórico retido e revisão que perdeu alcance. Retomar após interrupção sem duplicar trabalho publicado.
6. Caso a geração de chunks precise de texto descartado pelo perfil estrutural, usar uma fonte autorizada para o conteúdo original. Informar cobertura ausente quando a fonte não estiver acessível.

**Aceite.** Interromper e retomar a retro-varredura. Alterar um arquivo durante a execução. Verificar prioridade, atualização atômica, versão consultada e progresso preservado. Cobrir merges, mudanças de perfil, chunks reaproveitados e ausência de fonte histórica.

## 11. Interfaces e evolução

- **Biblioteca Rust.** APIs para registrar repositório, indexar, atualizar, consultar, verificar, medir e compactar. Cada consumidor controla o ciclo de vida. A integração Go–Rust e a forma de entrega ao Maat exigem decisão técnica.
- **Biblioteca Rust.** Expor abertura da base, ingestão Git, indexação da worktree, watcher de arquivos, consultas estruturais e semânticas, verificação e métricas. O consumidor fornece repositório e caminho do banco, integra a API ao seu ciclo de vida e controla limites e cancelamento. A biblioteca não inicia processos nem implementa transporte.
- **Evolução.** Permitir extensões opcionais e versionadas para resolução de símbolos, tipos, referências semânticas, CFG, DFG, call graph, dependências e Code Property Graph. A primeira entrega não exige um grafo semântico completo. gRPC é uma opção de transporte futuro.

## 12. Cópia estrutural remota

**SYN-01.** Permitir um remoto estrutural paralelo associado a um remote Git. Integrar push e pull por plugin, helper ou comandos pareados. A escolha do mecanismo está aberta. A biblioteca local deve continuar disponível sem esse remoto.

**SYN-02.** Transferir objetos imutáveis endereçados por conteúdo, ancestralidade, raízes, referências e metadados de formato. Negociar os objetos ausentes. Validar integridade e compatibilidade. Reconstruir a base local a partir dos objetos recebidos. O protocolo transfere objetos e referências. O arquivo Turso e seus sidecars pertencem à persistência local.

**SYN-03.** Tratar as atualizações Git e estrutural como operações entre sistemas distintos. Usar estado persistente de pendência, retries idempotentes e controle concorrente de referências. Definir ordem de publicação, retomada, autenticação, retenção e coleta de lixo. O remoto pode manter seu próprio WAL ou log de transações.

**Aceite.** Testar branches, merges, restauração limpa, segundo push sem novos objetos, interrupção, retomada, conflito, objeto corrompido e sucesso Git com falha de publicação estrutural.

## 13. Medição e validação

A pergunta experimental é se o FastCQ consegue mapear o histórico integral suportado, responder a consultas históricas com eficiência e manter o estado corrente atualizado. O volume armazenado continua um objetivo de engenharia. O percentual relativo ao Git serve como referência, por decisão posterior do usuário. Não há percentual mínimo para aprovação.

| Medida | Procedimento |
|---|---|
| Taxa de mapeamento | Dividir bytes fonte descomprimidos efetivamente processados pelo tempo de ingestão fria até a publicação durável. Registrar se a contagem é por blob ou par blob/linguagem. |
| Tempo de reindexação | Medir evento ou solicitação até publicação e consulta observável. Separar edição pontual, vários arquivos, novo commit, mudança de branch e verificação sem mudanças. |
| Armazenamento | Medir arquivo, sidecars necessários, pico, packs, índices e bytes por nó, estrutura, arquivo e commit. Registrar política de fechamento e checkpoint. |
| Referência Git | Reportar % em relação ao diretório Git, aos objetos empacotados e ao conjunto de blobs fonte indexados. Indicar perfis de fidelidade, exclusões, compressão e deduplicação. |
| Consultas | Medir p50, p95, p99 e máximo, em processo frio e aquecido. Cobrir símbolo exato, nome frequente e ambíguo, impacto profundo e com muitos dependentes, fluxo, AST herdado, snapshot, busca e contexto. |
| Recursos | Medir CPU, pico de RSS, bytes lidos, amplificação de escrita e leitura, custo dos índices de chaves e concorrência de listener, consultas e histórico. |
| Operação | Medir compactação, tempo de recuperação, reconstrução a partir do Git, retomada e custo de publicação. |

Usar o Maat em `/home/euclidesokamoto/projects/maat` como primeiro corpus. Incluir outros repositórios com tamanhos, linguagens, merges, branches, código gerado e binários variados. Fixar commits, refs, formatos, gramáticas, configuração, hardware, versão do Git e comandos. Comparar o mesmo escopo e a mesma carga quando a intenção for isolar o motor.

Comparar Git convencional e compactado, AST JSON, AST binário com Zstandard, BLOBs em SQLite e Turso, Merkle DAG, árvores sucintas e variantes com deltas. Manter libSQL e PostgreSQL do Maat como referências de implementações observadas. PostgreSQL usa um escopo de snapshot parcial concentrado no trunk e na branch atual em HEAD, conforme descrito na conversa. O relatório instrumentado cobre um snapshot corrente. Evitar extrapolar CPU, memória ou latência entre motores a partir de índices e esquemas diferentes.

**Validação independente.** Inventariar requisitos funcionais e não funcionais. Associar cada um a um check reproduzível. Rodar formatação, lint, testes debug e release, fixtures Git, verificações pela API, reabertura da base, testes de falha e benchmarks aplicáveis. Um validador independente repete as verificações. Corrigir falhas e repetir a validação até os checks acordados passarem. Registrar critérios, ambiente e resultados.

**Ensaio no Maat.** Mapear desde o commit inicial até os refs selecionados, comparar OIDs e estados com Git, publicar métricas e comparar com os relatórios existentes. Durante o uso da biblioteca, alterar temporariamente um arquivo, observar reindexação e mudança nos resultados e métricas, restaurar os bytes e confirmar o retorno ao estado esperado. Usar fixture ou cópia controlada quando a comparação exigir alterações no corpus.

## 14. Evidências registradas e lacunas

Os números abaixo vêm dos [relatórios do Maat](../reports/maat-history.md) e do [comparativo dos três bancos](../reports/database-comparison.md). São resultados históricos. Eles não são medições novas feitas para este documento.

| Evidência | Resultado registrado |
|---|---|
| Corpus | Fedora 45, x86_64. HEAD observado `0922d21a0f6951364d80661145998038fd546a27`. |
| Histórico | 405 commits, 413 relações de parent, 165 refs e 9 merges. Foram processados 5.663 pares blob/linguagem e 93.452.030 bytes fonte. |
| Turso Database | Crate `turso` `0.9.0-pre.6`. Histórico em 19,315 s a 4.838.313 B/s. Primeira varredura corrente em 74,764 s. Processo completo em 94,14 s. Pico de 702.060 KiB RSS. |
| Espaço Turso | 151.351.296 B de base e 436.752 B de WAL, somando 151.788.048 B. Reabertura em 0,09 s com `changed=0`. Esse tempo mede reabertura e verificação sem mudanças. |
| libSQL | Histórico em 20,211 s a 4.623.820 B/s. 44.134.400 B para a base histórica. 95.236.096 B com ocorrências correntes após compactação. |
| Referência Git | Diretório `.git` com 129.995.679 B, packs e índices com 127.484.696 B e pack temporário dos blobs fonte com 9.256.417 B. Os escopos têm fidelidades e dados diferentes. |
| PostgreSQL do Maat | 311.022.869 B em payloads atribuídos ao snapshot observado. A medição não isola tamanho físico e índices por repositório. O relato de indexações de minutos e retries expirados é operacional. |
| Consultas libSQL | Medição histórica aquecida em harness anterior. p50 de 0,068 ms para símbolo exato, 2,042 ms para referência frequente e 1,399 ms para impacto sintático limitado. p50 de 0,384 ms e 0,777 ms nos dois casos de leitura histórica de AST. O impacto teve cinco amostras; os tempos incluem custo de transporte e serialização daquele harness e não representam a API atual. |
| Listener | A rodada libSQL comprovou atualização de AST e de ocorrência após edição e restauração, com retorno ao estado lógico anterior. A latência equivalente de edição no Turso requer medição própria. |

O índice atual inclui 740 arquivos e 1.277.800 ocorrências correntes. O histórico guarda estados de arquivos por deltas contra o primeiro parent. As relações atuais de impacto são aproximações por grafia de identificadores. Consultas de símbolo histórico, resolução semântica, reconstrução integral verificada da árvore, diff por parent e busca semântica completa permanecem pendentes.

O checkpoint `cae7beb` preserva a base Turso. O executável de transporte criado durante o trabalho posterior foi removido para manter o produto como biblioteca Rust; os contratos de semântica foram preservados. O teste de consulta vetorial simples no Turso verificou similaridade de cosseno na versão fixada. Provedor de embeddings, projeção persistida e índice vetorial aproximado ainda exigem validação. Os resultados de um engine, schema e política de compactação não se transferem para os demais.

## 15. Entregas e decisões abertas

| Etapa | Saída esperada |
|---|---|
| Fundação | Validar Turso, bibliotecas e formato canônico. Registrar decisões arquiteturais, invariantes, plano de checks e corpus. Consolidar APIs e identidade do repositório. |
| Histórico e listener | Cobrir árvore histórica, merges, worktrees, remotes, retomada e publicação transacional. Medir indexação fria e incremental. |
| Impacto | Implementar relações, resolução disponível, reavaliação incremental, evidência e benchmark de extremos. |
| Fluxo | Entregar percurso dirigido, caminhos explicados e limites. Conferir `codebase_trace` e `codebase_how`. |
| Busca e contexto | Entregar busca estrutural, histórico de símbolos e contexto seletivo. Introduzir busca semântica do estado atual. Ampliar cobertura por retro-varredura. |
| Compactação e comparações | Medir formatos, granularidade da deduplicação, checkpoints e overhead. Comparar SQLite com o mesmo corpus. |
| Integrações posteriores | Fechar adaptação para Maat, sincronização Git pareada e extensões semânticas opcionais. |

Ainda precisam de decisão o contrato Go–Rust e o empacotamento, o layout físico dos aliases, a localização e retenção das projeções, o formato binário, a granularidade da deduplicação, a política de checkpoint, a resolução por linguagem, a fonte para chunks históricos e o mecanismo de push/pull pareado. As escolhas devem seguir evidência e decisões arquiteturais registradas.

## 16. Histórico das decisões

- O projeto começou com o nome provisório SCDB. A conversa explorou nomes ligados à autonomia, código-fonte, IA, dados, estado e consultas. Entre as opções discutidas estavam AutoCodeState, AutoCodeQuery e CodeQuery. O nome escolhido foi FastCQ.
- Rust foi confirmado como linguagem de implementação. Rust e Go foram confirmados como linguagens iniciais de entrada do parser.
- O experimento passou de inspeção da arquitetura para ingestão integral e medição em Fedora no repositório Maat. A validação incluiu editar um arquivo e observar a atualização automática com métricas.
- A revisão do armazenamento corrigiu o uso de libSQL e repetiu a execução com Turso Database. O comparativo escrito registra Turso, libSQL e PostgreSQL, com os limites das evidências. A direção para produção é embarcar Turso em uma biblioteca complementar.
- O tamanho do Git passou a ser referência, e as perguntas de desempenho passaram a incluir custo de índices, CPU, memória, latência de símbolos, impacto, histórico de comportamento, snapshot de HEAD e reindexação parcial.
- O produto mantém armazenamento local reconstruível e prevê cópia estrutural remota com push/pull pareado. O remoto pode manter seu próprio log durável.
- A promoção para produto preservou a base de código. Um checkpoint foi criado. As próximas etapas passaram a ser planejadas em conversa antes de novas alterações de implementação.
- A busca por significado foi escolhida para a expansão de busca. Ela começa pelo estado atual e ganha cobertura histórica por retro-varredura prioritariamente em segundo plano. A DAG estrutural e a projeção de embeddings se vinculam pela fonte e pela revisão.
- A modelagem incluiu repositórios sem provedor, associação posterior de remotes e reaproveitamento do histórico com visões local e remota.
- O desenho foi delimitado como biblioteca Rust para uso futuro pelo Maat. A ordem acordada é impacto, fluxo, busca e contexto. O nível de detalhe da modelagem de impacto foi aceito. Fluxo, busca, contexto e integração ainda precisam de conferência contra as operações do Maat.

## 17. Referências no repositório

- [README do FastCQ](../README.md)
- [Arquitetura](architecture/README.md)
- [Registro de requisitos e validação](requirements.md)
- [Relatório de mapeamento do Maat](../reports/maat-history.md)
- [Comparativo de Turso, libSQL e PostgreSQL](../reports/database-comparison.md)

## Apêndice A. Entidades e invariantes do modelo

As entidades abaixo formam um modelo lógico. O schema SQL pode consolidá-las quando isso reduzir custo sem perder os contratos.

| Entidade ou grupo | Conteúdo e vínculo |
|---|---|
| Repositório, remote, worktree e ref | Identidade estável, URL canônica, checkout e posição atual da referência. |
| Commit e parents | OID, parents ordenados e raiz ou outra forma de localizar o estado de arquivos. |
| Caminho, gramática, tipo e símbolo | Dicionários locais estáveis, com seleção da gramática e do perfil para cada estrutura. |
| Estado de arquivo e alteração | Caminho, revisão, AST ou motivo de exclusão. Estado persistente ou alterações por commit. |
| Pack e índice | Dados comprimidos, formato, checksum e localização de cada objeto no pack. |
| Delta e checkpoint | Transformação entre estados e ponto opcional de reconstrução. |
| Snapshot, registro, aresta e evidência | Estado publicado para consulta, entidades e vínculos com origem rastreável. |
| Perfil, chunk, embedding e ocorrência | Configuração de busca semântica, conteúdo reutilizável, vetor e localização por revisão. |
| Job, cobertura e progresso | Operações atuais e históricas, versão, prioridade, pendências e retomada. |

Cada raiz publicada deve descrever uma única revisão e um único conjunto de versões compatíveis. Cada referência persistida deve apontar para um objeto válido. A posição de uma ocorrência não altera a identidade de seu conteúdo. Um símbolo removido continua acessível nas revisões em que existia. Um indicador de cobertura não pode marcar uma projeção parcial como completa. Compactação e retenção devem preservar tudo que ainda está referenciado por revisões mantidas.

## Apêndice B. Reprodução da linha de base

As medições registradas foram executadas em Fedora. Os relatórios preservam os comandos da execução histórica. Use uma base vazia em um caminho separado para uma medição fria e a base existente para verificar retomada e reabertura. O formato `fastcq-turso-v1` rejeita a base antiga de libSQL. Para reproduzir a troca de motor, preserve a base antiga e reconstrua a base Turso em outro arquivo.

## Apêndice C. Matriz de validação por capacidade

| Referência | Verificação principal |
|---|---|
| REP-01 a REP-05 | Identidade antes e depois de adicionar remote. Isolamento, troca de caminho e visões local e remota. |
| IDX-01 a IDX-04 | Comparar OIDs, árvore, parents e refs com Git. Verificar merges, renames, force-push, exclusões e número de parses. |
| IDX-05 a IDX-07 | Simular rajada, perda de evento e falha antes da publicação. Conferir filtros, geração atual e atualização de métricas. |
| AST-01 a AST-02 | Fixtures por gramática, diretivas, indentação, erros e reconstrução byte a byte no perfil Lossless. |
| STO-01 a STO-06 | Vetores de hash determinísticos, navegação, packs corrompidos, limites e comparação física em corpus fixo. |
| DIF-01 a DIF-02 | Aplicar operações, obter hash de destino, comparar todos os parents e medir custo com e sem checkpoint. |
| IMP-01 a IMP-03 | Conferir dependentes, evidência, remoção, ciclos, precisão e latência durante a retro-varredura. |
| FLX-01 a FLX-02 | Conferir caminhos, limites e qualidade das evidências numa revisão fixa. |
| QRY-01 a QRY-04 | Conferir escopo, localização, símbolo histórico, materialização de HEAD e orçamento de contexto. |
| SEM-01 a SEM-04 | Consultar pela intenção, verificar cobertura, reaproveitamento, origem exata, troca de perfil e execução estrutural offline. |
| SYN-01 a SYN-03 | Repetir push/pull, verificar integridade, simular falha parcial, retomar e restaurar. |
| Persistência e API Rust | Reabrir base, executar migração, simular interrupção, validar a API e comparar adaptadores sob as mesmas condições. |

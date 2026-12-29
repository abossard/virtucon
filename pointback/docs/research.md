# What research says about feedback given while reviewing

Pointback rests on one belief: people work out what they want while they review and talk.
This page lists what published work says for and against that belief, and which design rules follow.

Two research agents gathered the claims. A second agent for each tried to refute them
against the source. The claims below are the versions that survived, with the checker's
corrections applied. Several sources were read as abstracts or summaries only.

**No study tests this product.** None looks at a person circling and talking about
AI-made work and an agent reading the record later. Every design rule here is an inference.

## The short answer

- Intentions and preferences can form during review. The support is real but mostly
  from small studies, case accounts and neighbouring fields.
- Talking can help. Being asked to give reasons can also change or worsen a judgement.
- Language models tend to commit early and check understanding too little.
- A summary that the person confirms is not proof that it is right.

## Rule 1: do not interrupt the review

The app never asks a question and shows nothing that needs an answer.

- In a step-based lab task, interruptions of 2.8 s and 4.4 s on average doubled and tripled
  sequence errors ([Altmann, Trafton & Hambrick 2014](https://www.interruptions.net/literature/Altmann-JExpPsycholGen14.pdf)).
  In a study of 54 students, essays were worse when interruptions came during outlining or
  writing (Foroughi et al. 2014, *Human Factors* 56:1262).
- Saying your thoughts aloud as they come did not measurably change task accuracy in a
  meta-analysis, though verbal reporting tended to make tasks slower
  ([Fox, Ericsson & Best 2011](https://pubmed.ncbi.nlm.nih.gov/21090887/)). A "relaxed" style that
  probes for feelings and reasons changed behaviour in a website study
  ([Hertzum, Hansen & Andersen 2009](https://orbit.dtu.dk/en/publications/scrutinising-usability-evaluation-does-thinking-aloud-affect-beha/)).

*Limits:* the interruptions studied were mostly unrelated tasks, not a listener's questions.

## Rule 2: keep the path, not only the last word

The record keeps order, time, withdrawn marks, returns to the same element and
self-corrections.

- A design student's intention developed while she reviewed her own drawing, and she found
  unintended effects that she then wanted
  ([Schön 1992](https://www.uio.no/studier/emner/matnat/ifi/IN1060/v25/pensum/schon_design-conversation.pdf)). One case, not a test.
- One practising architect's unplanned discoveries in his own sketches and new design
  requirements fed each other ([Suwa, Gero & Purcell 2000](https://dx.doi.org/10.1016/S0142-694X(99)00034-4)). One person.
- Problem and solution developed together for nine industrial designers
  ([Dorst & Cross 2001](https://opus.lib.uts.edu.au/handle/10453/3224)).
- Boehm, from practice rather than experiment: for new interactive systems, requirements are
  generally not knowable before building, because of "I'll know it when I see it"
  ([CMU/SEI-2000-SR-008](https://www.sei.cmu.edu/documents/5439/2000_003_001_13655.pdf)).
- First valuations can be set by arbitrary anchors and then applied consistently; exposure to
  trade-offs and repeated choices made preferences more stable
  ([Ariely et al. 2003](https://www.cmu.edu/dietrich/sds/docs/loewenstein/CoherentArbit.pdf);
  [Hoeffler & Ariely 1999](https://people.duke.edu/~dandan/webfiles/PapersPI/Constructing%20Stable%20Preferences.pdf)).
  The size of anchoring effects is disputed.

## Rule 3: let people react without giving reasons

A circle, a thumbs up or a thumbs down is complete feedback. Screenshots, not descriptions,
are the reference.

For talking:

- Prompting learners to explain material to themselves improved learning on average
  ([Bisra et al. 2018](https://www.gwern.net/doc/psychology/spaced-repetition/2018-bisra.pdf),
  g = 0.55). This is learning, not forming goals.
- Attentive, nonjudgmental listening made speakers clearer about their own attitudes, though
  not surer of being right ([Itzchakov et al. 2018](https://pubmed.ncbi.nlm.nih.gov/29347879)).
  The study compares better with worse listeners. It does not show that a silent recorder helps.

Against:

- Writing down reasons for liking posters led to choices people were less satisfied with later
  ([Wilson et al. 1993](https://metalab.psych.ucsb.edu/sites/default/files/publications/1993/1993-Introspecting-about-reasons-can-reduce-post-choice-satisfaction.pdf); 43 participants).
- Describing a face reduced later recognition of it in large replications
  ([Alogna et al. 2014](https://eprints.whiterose.ac.uk/id/eprint/81917/1/Delvenne2014_PPS.pdf)).
- Talking while solving hampered an insight problem and helped a non-insight one
  ([Macchi et al. 2025](https://www.mdpi.com/2079-3200/13/3/36)); earlier findings are mixed.

## Rule 4: read the whole session before building

The handoff asks the agent to read everything, then write one current brief with superseded
ideas marked.

- When a task was revealed piece by piece, every tested model did worse than with the whole
  task at once (39% average drop). Models answered early and leaned on those answers
  ([Laban et al. 2025](https://arxiv.org/pdf/2505.06120)). Contradicted feedback was not tested.

## Rule 5: say it back with quotes, and label guesses

- People work until they believe they understand each other well enough for the purpose, and
  the bar rises with the stakes
  ([Clark & Brennan 1991](https://web.stanford.edu/%7Eclark/1990s/Clark,%20H.H.%20_%20Brennan,%20S.E.%20_Grounding%20in%20communication_%201991.pdf)).
- Models produced far fewer grounding acts (clarifying, acknowledging, following up) than
  people did ([Shaikh et al. 2024](https://aclanthology.org/2024.naacl-long.348)). Older models.
- Many people did not notice when their survey answers were secretly reversed, and argued for
  the opposite view ([Hall et al. 2012](https://pmc.ncbi.nlm.nih.gov/articles/PMC3446893)). So a
  quick "yes, that's right" is weak evidence. Quote the person's own words next to any reading.
- Paraphrasing and inviting more made people feel more understood than advice or a bare
  acknowledgement ([Weger et al. 2014](https://fellow.app/wp-content/uploads/2022/01/The-Relative-Effectiveness-of-Active-Listening-in-Initial-Interactions-1.pdf)).
  Feeling understood is not the same as being understood.

## Rule 6: ask a few concrete questions

- On underspecified coding issues, talking with a simulated user improved results, and models
  rarely asked unless told to. Specific, task-level questions helped most
  ([Vijayvargiya et al.](https://arxiv.org/pdf/2502.13069v3)).
- Questions have a cost. In a preprint, people who answered two questions first reviewed the
  answer less and more often accepted one that broke a stated constraint (52% against 39%)
  ([Zheng et al. 2026](https://arxiv.org/pdf/2611.01087)).

## Rule 7: do not lock onto the first idea

- Examples can narrow later ideas, though the effect depends on conditions
  ([Jansson & Smith 1991; a meta-analysis by Sio et al. 2015](https://eld.bl.uk/catalog/100081707150_0x000001)
  found fewer categories but more novel ideas).
- With AI image support, one experiment found more fixation and fewer, less original ideas
  ([Wadinambiarachchi et al. 2024](https://arxiv.org/pdf/2403.11164); 60 participants).

So for open questions the agent is asked for two or three different directions.

## Rule 8: after building, account for every item

Because answering questions first can make people check the result less (rule 6), the agent
reports what changed for each point, including points it did not address.

## Worth testing with real users

- Does the live highlight help people feel heard without distracting them?
- Do agents that follow the protocol build better results than agents given a plain list?
- Do people read the summary back, or just approve it?

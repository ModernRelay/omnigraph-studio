Studio #259, spec 066. Synthetic fixtures only (dev/workflows, omnigraph-server 0.18.1, local); no real graph touched.
before = 536035dc, after = the commit that follows it on feat/stored-workflows-b7. Same steps for both (flow1):
  01 the saved view "People by name" (file view of all_people: hides p.slug, sorts p.name desc) opens with its answer
  02 the cursor moves into the file's other query, other_people
  03 other_people is run in the view's tab
before/03: the view's hidden column and descending sort are applied to other_people's rows (finding 1).
after/03:  other_people's answer is plain; the view's arrangement is not touched.
The five other findings have no visible frame; they are covered by tests (checks.txt).

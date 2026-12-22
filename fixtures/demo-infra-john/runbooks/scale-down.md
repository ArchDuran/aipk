# Take index servers out for maintenance

`kubectl --context prod-us-1 -n search scale deploy/index --replicas=<n>`

Normal size: 12. The service needs at least 8.
